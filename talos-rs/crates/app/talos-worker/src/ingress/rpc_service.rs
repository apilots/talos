//! Network service projection over the shared protected Harness adapter.

use super::*;
use agent_protocol::generated_pb_codecs::{
    decode_child_session, decode_subagent_page, encode_subagent_page_result_infallible,
};

#[path = "rpc_queue.rs"]
mod queue;

impl AgentHarnessRpcAdapter {
    fn coordinator_session<'a>(
        &self,
        auth: Option<pb::NodeAuth>,
        session: Option<pb::SessionContext>,
        caller: Option<&'a pb::CoordinatorCallContext>,
    ) -> TalosResult<(NodeAuth, agent_protocol::AgentSessionContext, &'a str)> {
        let (auth, session) = self.session_context(auth, session)?;
        let peer = self.coordinator_id(caller, &session)?;
        Ok((auth, session, peer))
    }

    async fn serve_maintenance(
        &self,
        request: Request<pb::SessionRequest>,
        operation: SessionMaintenance,
    ) -> Result<Response<pb::EmptyResponse>, Status> {
        let request = request.into_inner();
        let (auth, params, peer) = self
            .coordinator_session(request.auth, request.params, request.caller.as_ref())
            .map_err(status_from_error)?;
        let lease = self.execution.authorize(&auth).map_err(status_from_error)?;
        self.execution
            .session_gate
            .check_owner(&params, lease.account())
            .map_err(status_from_error)?;
        let expected_history_cursor = agent_protocol::execution_state_pb::decode_history_cursor(
            request.expected_history_cursor.ok_or_else(|| {
                status_from_error(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Session history cursor is required",
                ))
            })?,
        )
        .map_err(status_from_error)?;
        let result = self
            .execution
            .maintain_session(params, expected_history_cursor, peer, operation)
            .await
            .map_err(status_from_error)?;
        Ok(Response::new(empty_response(result)))
    }
}

#[tonic::async_trait]
impl pb::agent_harness_rpc_server::AgentHarnessRpc for AgentHarnessRpcAdapter {
    async fn import_subagents(
        &self,
        request: Request<pb::ImportSubagentsRequest>,
    ) -> Result<Response<pb::EmptyResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let (auth, root, _) =
                self.coordinator_session(request.auth, request.root, request.caller.as_ref())?;
            self.execution
                .import_subagents(
                    &auth,
                    root,
                    request
                        .children
                        .into_iter()
                        .map(decode_child_session)
                        .collect::<TalosResult<Vec<_>>>()?,
                    /*register*/ false,
                )
                .await
        }
        .await;
        Ok(Response::new(empty_response(result)))
    }
    async fn session_subagents(
        &self,
        request: Request<pb::SessionSubagentsRequest>,
    ) -> Result<Response<pb::SessionSubagentsResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let (auth, root, _) =
                self.coordinator_session(request.auth, request.root, request.caller.as_ref())?;
            self.execution
                .session_subagents(
                    &auth,
                    root,
                    decode_subagent_page(request.page.ok_or_else(invalid_request)?)?,
                )
                .await
        }
        .await;
        Ok(Response::new(pb::SessionSubagentsResponse {
            result: Some(match result {
                Ok(page) => pb::session_subagents_response::Result::Page(
                    encode_subagent_page_result_infallible(page),
                ),
                Err(error) => pb::session_subagents_response::Result::Failure(failure(&error)),
            }),
        }))
    }
    async fn automation(
        &self,
        request: Request<pb::AutomationRequest>,
    ) -> Result<Response<pb::AutomationResponse>, Status> {
        use pb::automation_response::Result;
        let result = match self.serve_automation(request.into_inner()).await {
            Ok(reply) => Result::Reply(Box::new(
                agent_protocol::generated_pb_codecs::encode_worker_automation_reply_infallible(
                    reply,
                ),
            )),
            Err(error) => Result::Failure(Box::new(failure(&error))),
        };
        Ok(Response::new(pb::AutomationResponse {
            result: Some(result),
        }))
    }

    async fn session_send(
        &self,
        request: Request<pb::SessionSendRequest>,
    ) -> Result<Response<pb::SessionSendResponse>, Status> {
        use pb::session_send_response::Result;
        let result = match self.serve_session_send(request.into_inner()).await {
            Ok(reply) => Result::Reply(
                agent_protocol::generated_pb_codecs::encode_session_send_response_infallible(reply),
            ),
            Err(error) => Result::Failure(failure(&error)),
        };
        Ok(Response::new(pb::SessionSendResponse {
            result: Some(result),
        }))
    }

    async fn message_queue(
        &self,
        request: Request<pb::MessageQueueRequest>,
    ) -> Result<Response<pb::MessageQueueResponse>, Status> {
        use pb::message_queue_response::Result;
        let result = match self.serve_queue(request.into_inner()).await {
            Ok(reply) => Result::Reply(
                agent_protocol::generated_pb_codecs::encode_queue_reply_infallible(reply),
            ),
            Err(error) => Result::Failure(failure(&error)),
        };
        Ok(Response::new(pb::MessageQueueResponse {
            result: Some(result),
        }))
    }

    async fn fork_session_history(
        &self,
        request: Request<pb::ForkSessionHistoryRequest>,
    ) -> Result<Response<pb::ForkSessionHistoryResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let auth = node_pb::decode_auth(request.auth)?;
            self.execution.authorize(&auth)?;
            let params = agent_protocol::session_fork_pb::decode_params(
                request.params,
                &self.execution.config.read().expect("Worker config lock"),
            )?;
            let peer = self.coordinator_id(request.caller.as_ref(), &params.source)?;
            self.execution.fork_session_history(params, peer).await
        }
        .await;
        Ok(Response::new(pb::ForkSessionHistoryResponse {
            result: Some(match result {
                Ok(offset) => pb::fork_session_history_response::Result::CopiedThrough(offset),
                Err(error) => pb::fork_session_history_response::Result::Failure(failure(&error)),
            }),
        }))
    }

    async fn read_execution_payload(
        &self,
        request: Request<pb::ReadExecutionPayloadRequest>,
    ) -> Result<Response<pb::ReadExecutionPayloadResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let params = request.params.ok_or_else(invalid_request)?;
            let session =
                self.history_context(request.auth, params.session, request.caller.as_ref())?;
            let identity = harness_pb::decode_turn_ref(params.identity)?;
            self.history_payload(agent_protocol::AgentExecutionPayloadParams {
                session,
                identity,
                payload_id: params.payload_id,
                offset: params.offset,
                limit: params.limit as usize,
            })
            .await
        }
        .await;
        Ok(Response::new(pb::ReadExecutionPayloadResponse {
            result: Some(match result {
                Ok(value) => {
                    pb::read_execution_payload_response::Result::Chunk(pb::ExecutionPayloadChunk {
                        data: value.data,
                        next_offset: value.next_offset,
                    })
                }
                Err(error) => pb::read_execution_payload_response::Result::Failure(failure(&error)),
            }),
        }))
    }

    async fn read_session_events(
        &self,
        request: Request<pb::ReadSessionEventsRequest>,
    ) -> Result<Response<pb::ReadSessionEventsResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let session =
                self.history_context(request.auth, request.params, request.caller.as_ref())?;
            self.history_events(agent_protocol::AgentSessionEventsParams {
                session,
                after_cursor: request
                    .after_cursor
                    .map(agent_protocol::execution_events_pb::decode_cursor)
                    .transpose()?,
                limit: request.limit as usize,
            })
            .await
            .and_then(agent_protocol::execution_events_pb::encode_page)
        }
        .await;
        Ok(Response::new(pb::ReadSessionEventsResponse {
            result: Some(match result {
                Ok(page) => pb::read_session_events_response::Result::Page(page),
                Err(error) => pb::read_session_events_response::Result::Failure(failure(&error)),
            }),
        }))
    }

    type StartStream = RpcStream<pb::RunResponse>;
    type SubmitInputStream = RpcStream<pb::InputResponse>;
    type CompactSessionStream = RpcStream<pb::RunResponse>;
    type FormDreamMemoryStream = RpcStream<pb::FormDreamMemoryResponse>;

    async fn set_registration_admission(
        &self,
        request: Request<pb::SetRegistrationAdmissionRequest>,
    ) -> Result<Response<pb::SetRegistrationAdmissionResponse>, Status> {
        use pb::set_registration_admission_response::Result;
        let result = match self.registration_admission(request.into_inner()).await {
            Ok(Some(hint)) => Result::Wake(hint),
            Ok(None) => Result::Completed(pb::Empty {}),
            Err(error) => Result::Failure(failure(&error)),
        };
        Ok(Response::new(pb::SetRegistrationAdmissionResponse {
            result: Some(result),
        }))
    }

    async fn read_session_execution_state(
        &self,
        request: Request<pb::ReadSessionExecutionStateRequest>,
    ) -> Result<Response<pb::SessionExecutionStateResponse>, Status> {
        Ok(Response::new(pb::SessionExecutionStateResponse {
            result: Some(
                match self.read_execution_state(request.into_inner()).await {
                    Ok(state) => pb::session_execution_state_response::Result::State(
                        agent_protocol::execution_state_pb::encode_state(state),
                    ),
                    Err(error) => {
                        pb::session_execution_state_response::Result::Failure(failure(&error))
                    }
                },
            ),
        }))
    }

    async fn start(
        &self,
        request: Request<Streaming<pb::StartRequest>>,
    ) -> Result<Response<Self::StartStream>, Status> {
        self.serve_start(Box::pin(request.into_inner())).await
    }

    async fn compact_session(
        &self,
        request: Request<Streaming<pb::CompactSessionRequest>>,
    ) -> Result<Response<Self::CompactSessionStream>, Status> {
        self.serve_compact_session(Box::pin(request.into_inner()))
            .await
    }

    async fn submit_input(
        &self,
        request: Request<Streaming<pb::SubmitInputRequest>>,
    ) -> Result<Response<Self::SubmitInputStream>, Status> {
        self.serve_submit_input(Box::pin(request.into_inner()))
            .await
    }

    async fn interrupt(
        &self,
        request: Request<pb::InterruptRequest>,
    ) -> Result<Response<pb::InterruptResponse>, Status> {
        let request = request.into_inner();
        let auth = node_pb::decode_auth(request.auth).map_err(status_from_error)?;
        self.execution.authorize(&auth).map_err(status_from_error)?;
        let params = harness_pb::decode_interrupt_params(request.params.ok_or_else(|| {
            status_from_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "missing interrupt params",
            ))
        })?)
        .map_err(status_from_error)?;
        let peer = request
            .caller
            .as_ref()
            .map(|caller| caller.coordinator_id.as_str())
            .ok_or_else(|| status_from_error(invalid_request()))?;
        let prepared = self
            .execution
            .prepare_interrupt(&auth, &params, peer)
            .map_err(status_from_error)?;
        let result = self
            .execution
            .finish_interrupt(params, peer, prepared)
            .await;
        Ok(Response::new(pb::InterruptResponse {
            result: Some(match result {
                Ok(value) => pb::interrupt_response::Result::Interrupted(
                    harness_pb::encode_interrupt_outcome(value),
                ),
                Err(error) => pb::interrupt_response::Result::Failure(failure(&error)),
            }),
        }))
    }

    async fn clear_session(
        &self,
        request: Request<pb::SessionRequest>,
    ) -> Result<Response<pb::EmptyResponse>, Status> {
        self.serve_maintenance(request, SessionMaintenance::Clear)
            .await
    }

    async fn retire_session(
        &self,
        request: Request<pb::SessionRequest>,
    ) -> Result<Response<pb::EmptyResponse>, Status> {
        self.serve_maintenance(request, SessionMaintenance::Retire)
            .await
    }

    async fn close_session(
        &self,
        request: Request<pb::SessionRequest>,
    ) -> Result<Response<pb::EmptyResponse>, Status> {
        self.serve_maintenance(request, SessionMaintenance::Close)
            .await
    }

    async fn read_workspace_memory(
        &self,
        request: Request<pb::SessionRequest>,
    ) -> Result<Response<pb::WorkspaceMemoryResponse>, Status> {
        let request = request.into_inner();
        let (_, context) = self
            .session_context(request.auth, request.params)
            .map_err(status_from_error)?;
        let harness = self
            .execution
            .harness(&context.agent_id)
            .map_err(status_from_error)?;
        let result = harness.read_workspace_memory(context).await;
        Ok(Response::new(pb::WorkspaceMemoryResponse {
            result: Some(
                match result.and_then(agent_protocol::memory_pb::encode_snapshot) {
                    Ok(snapshot) => pb::workspace_memory_response::Result::Snapshot(snapshot),
                    Err(error) => pb::workspace_memory_response::Result::Failure(failure(&error)),
                },
            ),
        }))
    }

    async fn update_workspace_memory(
        &self,
        request: Request<pb::UpdateWorkspaceMemoryRequest>,
    ) -> Result<Response<pb::WorkspaceMemoryResponse>, Status> {
        let request = request.into_inner();
        let params = request.params.ok_or_else(|| {
            status_from_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "missing memory params",
            ))
        })?;
        let (_, context) = self
            .session_context(request.auth, params.context)
            .map_err(status_from_error)?;
        let update = agent_protocol::memory_pb::decode_update(params.update.ok_or_else(|| {
            status_from_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "missing memory update",
            ))
        })?)
        .map_err(status_from_error)?;
        let harness = self
            .execution
            .harness(&context.agent_id)
            .map_err(status_from_error)?;
        let result = harness.update_workspace_memory(context, update).await;
        Ok(Response::new(pb::WorkspaceMemoryResponse {
            result: Some(
                match result.and_then(agent_protocol::memory_pb::encode_snapshot) {
                    Ok(snapshot) => pb::workspace_memory_response::Result::Snapshot(snapshot),
                    Err(error) => pb::workspace_memory_response::Result::Failure(failure(&error)),
                },
            ),
        }))
    }

    async fn generate_session_title(
        &self,
        request: Request<pb::GenerateSessionTitleRequest>,
    ) -> Result<Response<pb::GenerateSessionTitleResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let auth = node_pb::decode_auth(request.auth)?;
            let lease = self.execution.authorize(&auth)?;
            let params = agent_protocol::session_title_pb::decode_params(request.params, &self.execution.config.read().expect("Worker config lock poisoned"))?;
            self.coordinator_id(request.caller.as_ref(), &params.session)?;
            let harness = self.execution.harness(&params.session.agent_id)?;
            tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = harness.generate_session_title(params) => result }
        }.await;
        Ok(Response::new(pb::GenerateSessionTitleResponse {
            result: Some(match result {
                Ok(Some(value)) => pb::generate_session_title_response::Result::Generated(
                    agent_protocol::session_title_pb::encode_result(value),
                ),
                Ok(None) => pb::generate_session_title_response::Result::NoInput(pb::Empty {}),
                Err(error) => pb::generate_session_title_response::Result::Failure(failure(&error)),
            }),
        }))
    }

    async fn form_dream_memory(
        &self,
        request: Request<Streaming<pb::FormDreamMemoryRequest>>,
    ) -> Result<Response<Self::FormDreamMemoryStream>, Status> {
        self.serve_dream_memory(Box::pin(request.into_inner()))
            .await
    }

    async fn shutdown(
        &self,
        request: Request<pb::ShutdownRequest>,
    ) -> Result<Response<pb::EmptyResponse>, Status> {
        let request = request.into_inner();
        let auth = node_pb::decode_auth(request.auth).map_err(status_from_error)?;
        self.execution.authorize(&auth).map_err(status_from_error)?;
        let params = request.params.ok_or_else(|| {
            status_from_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "missing shutdown params",
            ))
        })?;
        let harness = self
            .execution
            .harness(&params.agent_id)
            .map_err(status_from_error)?;
        let result = self
            .execution
            .shutdown_harness(
                &params.agent_id,
                harness,
                Duration::from_millis(params.timeout_ms),
            )
            .await;
        Ok(Response::new(empty_response(result)))
    }
}
