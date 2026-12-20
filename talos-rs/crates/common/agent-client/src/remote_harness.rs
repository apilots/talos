//! Typed Harness delegation over the existing remote transport.

use super::*;
use agent_protocol::generated_pb_codecs::{
    decode_subagent_page_result, encode_child_session_infallible, encode_subagent_page,
};

impl AgentHarness for RemoteAgentClient {
    fn import_subagents(
        &self,
        root: AgentSessionContext,
        children: Vec<agent_protocol::ChildSession>,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            self.check_agent(&root.agent_id)?;
            let request = pb::ImportSubagentsRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                caller: Some(self.execution_caller(&root, None, None)),
                root: Some(harness_pb::encode_session_context(root)),
                children: children
                    .into_iter()
                    .map(encode_child_session_infallible)
                    .collect(),
            };
            let wait = Duration::from_secs(30);
            let response = rpc_response(
                self.transport.import_subagents(rpc_request(request, wait)),
                wait,
            )
            .await?
            .into_inner();
            decode_empty(response)
        })
    }
    fn session_subagents(
        &self,
        root: AgentSessionContext,
        page: talos_types::SessionSubagentsRequest,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::ChildPage>> {
        Box::pin(async move {
            self.check_agent(&root.agent_id)?;
            let request = pb::SessionSubagentsRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                caller: Some(self.execution_caller(&root, None, None)),
                root: Some(harness_pb::encode_session_context(root)),
                page: Some(encode_subagent_page(page)?),
            };
            let wait = Duration::from_secs(30);
            let response = rpc_response(
                self.transport.session_subagents(rpc_request(request, wait)),
                wait,
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::session_subagents_response::Result::Page(page) => {
                    decode_subagent_page_result(page)
                }
                pb::session_subagents_response::Result::Failure(error) => {
                    Err(error_pb::decode_failure(error)?)
                }
            }
        })
    }
    fn automation(
        &self,
        context: agent_protocol::AgentContext,
        command: agent_protocol::WorkerAutomationCommand,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::WorkerAutomationReply>> {
        use agent_protocol::generated_pb_codecs::{
            decode_worker_automation_reply, encode_worker_automation_command_infallible,
        };
        Box::pin(async move {
            self.check_agent(&context.session.agent_id)?;
            let caller = self.execution_caller(&context.session, None, context.project_id.clone());
            let request = pb::AutomationRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                caller: Some(caller),
                context: Some(harness_pb::encode_context(context)?),
                command: Some(encode_worker_automation_command_infallible(command)),
            };
            let wait = Duration::from_secs(30);
            let response =
                rpc_response(self.transport.automation(rpc_request(request, wait)), wait)
                    .await?
                    .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::automation_response::Result::Reply(reply) => {
                    decode_worker_automation_reply(*reply)
                }
                pb::automation_response::Result::Failure(error) => {
                    Err(error_pb::decode_failure(*error)?)
                }
            }
        })
    }

    fn session_delivery(
        &self,
        scope: agent_protocol::DeliveryScope,
        owner: String,
        command: agent_protocol::DeliveryCommand,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::DeliveryReply>> {
        use agent_protocol::{
            generated_pb_codecs::{decode_delivery_reply, encode_delivery_command_infallible},
            DeliveryScope,
        };
        use pb::{session_delivery_request::Scope, session_delivery_response::Result};
        Box::pin(async move {
            self.check_agent(&scope.session().agent_id)?;
            let (caller, scope) = match scope {
                DeliveryScope::Saved(session) => (
                    self.execution_caller(&session, None, None),
                    Scope::Saved(Box::new(harness_pb::encode_session_context(*session))),
                ),
                DeliveryScope::Prepared(context) => (
                    self.execution_caller(&context.session, None, context.project_id.clone()),
                    Scope::Prepared(Box::new(harness_pb::encode_context(*context)?)),
                ),
            };
            let request = pb::SessionDeliveryRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                caller: Some(caller),
                owner,
                scope: Some(scope),
                command: Some(encode_delivery_command_infallible(command)),
            };
            let wait = Duration::from_secs(30);
            let response = rpc_response(
                self.transport.session_delivery(rpc_request(request, wait)),
                wait,
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                Result::Reply(reply) => decode_delivery_reply(*reply),
                Result::Failure(error) => Err(error_pb::decode_failure(*error)?),
            }
        })
    }
    fn message_queue(
        &self,
        context: agent_protocol::AgentContext,
        command: agent_protocol::QueueCommand,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::QueueReply>> {
        use agent_protocol::generated_pb_codecs::{
            decode_queue_reply, encode_queue_command_infallible,
        };
        Box::pin(async move {
            self.check_agent(&context.session.agent_id)?;
            let caller = self.execution_caller(&context.session, None, context.project_id.clone());
            let transport_error = queue_transport_error(&command);
            let request = pb::MessageQueueRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                caller: Some(caller),
                context: Some(harness_pb::encode_context(context)?),
                command: Some(encode_queue_command_infallible(command)),
            };
            let wait = Duration::from_secs(30);
            let response = rpc_response(
                self.transport.message_queue(rpc_request(request, wait)),
                wait,
            )
            .await
            .map_err(transport_error)?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::message_queue_response::Result::Reply(reply) => decode_queue_reply(reply),
                pb::message_queue_response::Result::Failure(error) => {
                    Err(error_pb::decode_failure(error)?)
                }
            }
        })
    }

    fn generate_session_title(
        &self,
        params: agent_protocol::AgentSessionTitleParams,
    ) -> AgentFuture<'_, AgentResult<Option<agent_protocol::AgentSessionTitleResult>>> {
        Box::pin(async move {
            self.check_agent(&params.session.agent_id)?;
            let caller =
                self.execution_caller(&params.session, Some(params.identity.turn_id.clone()), None);
            let response = rpc_response(
                self.transport.generate_session_title(rpc_request(
                    pb::GenerateSessionTitleRequest {
                        auth: Some(node_pb::encode_auth(self.auth.clone())),
                        caller: Some(caller),
                        params: Some(agent_protocol::session_title_pb::encode_params(params)),
                    },
                    Duration::from_secs(300),
                )),
                Duration::from_secs(300),
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::generate_session_title_response::Result::Generated(result) => {
                    agent_protocol::session_title_pb::decode_result(result).map(Some)
                }
                pb::generate_session_title_response::Result::NoInput(_) => Ok(None),
                pb::generate_session_title_response::Result::Failure(error) => {
                    Err(error_pb::decode_failure(error)?)
                }
            }
        })
    }

    fn fork_session_history(
        &self,
        params: agent_protocol::AgentSessionForkParams,
    ) -> AgentFuture<'_, AgentResult<i64>> {
        Box::pin(async move {
            self.check_agent(&params.source.agent_id)?;
            let caller = self.execution_caller(&params.source, None, None);
            let request = pb::ForkSessionHistoryRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                caller: Some(caller),
                params: Some(agent_protocol::session_fork_pb::encode_params(params)),
            };
            let wait = Duration::from_secs(300);
            let response = rpc_response(
                self.transport
                    .fork_session_history(rpc_request(request, wait)),
                wait,
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::fork_session_history_response::Result::CopiedThrough(offset) => Ok(offset),
                pb::fork_session_history_response::Result::Failure(error) => {
                    Err(error_pb::decode_failure(error)?)
                }
            }
        })
    }

    fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::AgentExecutionPayloadResult>> {
        Box::pin(async move {
            self.check_agent(&params.session.agent_id)?;
            let caller =
                self.execution_caller(&params.session, Some(params.identity.turn_id.clone()), None);
            let request = pb::ReadExecutionPayloadRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                caller: Some(caller),
                params: Some(pb::ReadExecutionPayloadParams {
                    session: Some(harness_pb::encode_session_context(params.session)),
                    identity: Some(harness_pb::encode_turn_ref(params.identity)),
                    payload_id: params.payload_id,
                    offset: params.offset,
                    limit: params.limit.min(256 * 1024) as u32,
                }),
            };
            let response = rpc_response(
                self.transport
                    .clone()
                    .read_execution_payload(rpc_request(request, RPC_WAIT)),
                RPC_WAIT,
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::read_execution_payload_response::Result::Chunk(value) => {
                    if value.data.len() > 256 * 1024 {
                        return Err(invalid_response());
                    }
                    Ok(agent_protocol::AgentExecutionPayloadResult {
                        data: value.data,
                        next_offset: value.next_offset,
                    })
                }
                pb::read_execution_payload_response::Result::Failure(error) => {
                    Err(error_pb::decode_failure(error)?)
                }
            }
        })
    }

    fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::AgentSessionEventsResult>> {
        Box::pin(async move {
            self.check_agent(&params.session.agent_id)?;
            let caller = self.execution_caller(&params.session, None, None);
            let response = rpc_response(
                self.transport.read_session_events(rpc_request(
                    pb::ReadSessionEventsRequest {
                        auth: Some(node_pb::encode_auth(self.auth.clone())),
                        params: Some(harness_pb::encode_session_context(params.session)),
                        caller: Some(caller),
                        after_cursor: params
                            .after_cursor
                            .map(agent_protocol::execution_events_pb::encode_cursor),
                        limit: params.limit.min(agent_protocol::MAX_EXECUTION_PAGE_EVENTS) as u32,
                    },
                    RPC_WAIT,
                )),
                RPC_WAIT,
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::read_session_events_response::Result::Page(page) => {
                    agent_protocol::execution_events_pb::decode_page(page)
                }
                pb::read_session_events_response::Result::Failure(error) => {
                    Err(error_pb::decode_failure(error)?)
                }
            }
        })
    }

    fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<agent_protocol::SessionExecutionState>>> {
        Box::pin(async move {
            self.check_agent(&session.agent_id)?;
            let caller = self.execution_caller(&session, None, None);
            let response = rpc_response(
                self.transport.read_session_execution_state(rpc_request(
                    pb::ReadSessionExecutionStateRequest {
                        auth: Some(node_pb::encode_auth(self.auth.clone())),
                        params: Some(harness_pb::encode_session_context(session)),
                        caller: Some(caller),
                    },
                    RPC_WAIT,
                )),
                RPC_WAIT,
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::session_execution_state_response::Result::State(state) => {
                    agent_protocol::execution_state_pb::decode_state(state).map(Some)
                }
                pb::session_execution_state_response::Result::Failure(error) => {
                    Err(error_pb::decode_failure(error)?)
                }
            }
        })
    }

    fn start(&self, params: AgentRunParams) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        Box::pin(self.run_start(params))
    }
    fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> AgentFuture<'_, AgentResult<AgentAdmission>> {
        Box::pin(self.run_input(params))
    }
    fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> AgentFuture<'_, AgentResult<AgentInterruptOutcome>> {
        Box::pin(self.run_interrupt(params))
    }
    fn compact_session(
        &self,
        context: AgentContext,
    ) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        Box::pin(self.run_compact(context))
    }
    fn clear_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(self.run_session(params, expected_history_cursor, SessionOperation::Clear))
    }
    fn retire_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(self.run_session(params, expected_history_cursor, SessionOperation::Retire))
    }
    fn close_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(self.run_session(params, expected_history_cursor, SessionOperation::Close))
    }
    fn read_workspace_memory(
        &self,
        context: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<talos_memory::UserWorkspaceMemorySnapshot>> {
        Box::pin(async move {
            self.check_agent(&context.agent_id)?;
            let caller = self.execution_caller(&context, None, None);
            let mut request = tonic::Request::new(pb::SessionRequest {
                expected_history_cursor: None,
                caller: Some(caller),
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                params: Some(harness_pb::encode_session_context(context)),
            });
            request.set_timeout(Duration::from_secs(10));
            let response = rpc_response(
                self.transport.clone().read_workspace_memory(request),
                Duration::from_secs(10),
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::workspace_memory_response::Result::Snapshot(value) => {
                    agent_protocol::memory_pb::decode_snapshot(value)
                }
                pb::workspace_memory_response::Result::Failure(value) => {
                    Err(error_pb::decode_failure(value)?)
                }
            }
        })
    }

    fn update_workspace_memory(
        &self,
        context: AgentSessionContext,
        update: talos_memory::UserWorkspaceMemoryUpdate,
    ) -> AgentFuture<'_, AgentResult<talos_memory::UserWorkspaceMemorySnapshot>> {
        Box::pin(async move {
            self.check_agent(&context.agent_id)?;
            let mut request = tonic::Request::new(pb::UpdateWorkspaceMemoryRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                params: Some(pb::UpdateWorkspaceMemoryParams {
                    context: Some(harness_pb::encode_session_context(context)),
                    update: Some(agent_protocol::memory_pb::encode_update(update)),
                }),
            });
            request.set_timeout(Duration::from_secs(10));
            let response = rpc_response(
                self.transport.clone().update_workspace_memory(request),
                Duration::from_secs(10),
            )
            .await?
            .into_inner();
            match response.result.ok_or_else(invalid_response)? {
                pb::workspace_memory_response::Result::Snapshot(value) => {
                    agent_protocol::memory_pb::decode_snapshot(value)
                }
                pb::workspace_memory_response::Result::Failure(value) => {
                    Err(error_pb::decode_failure(value)?)
                }
            }
        })
    }

    fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::DreamMemoryResult>> {
        self.run_dream_memory(params)
    }

    fn shutdown(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(self.run_shutdown(timeout))
    }
}

fn queue_transport_error(
    command: &agent_protocol::QueueCommand,
) -> impl FnOnce(TalosError) -> TalosError + use<> {
    use agent_protocol::QueueCommand::{Add, Start, Steer};
    let admission = matches!(command, Start { .. } | Steer { .. } | Add(_));
    move |error| {
        if admission {
            agent_protocol::AgentAdmissionUnconfirmed::wrap(error)
        } else {
            error
        }
    }
}

#[test]
fn remote_steer_delivery_failure_preserves_command_lease() {
    use agent_protocol::{AgentAdmissionUnconfirmed, QueueCommand};
    let lost = || TalosError::new(ErrorCode::Timeout, "reply lost");
    let steer = QueueCommand::Steer {
        message_id: "input".into(),
        turn_id: "turn".into(),
        command: None,
    };
    assert!(AgentAdmissionUnconfirmed::contains(&queue_transport_error(
        &steer
    )(lost())));
    assert!(!AgentAdmissionUnconfirmed::contains(
        &queue_transport_error(&QueueCommand::List)(lost())
    ));
}
