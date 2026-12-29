use talos_agent_api::{
    AgentMessage, AgentMessageBlockContent, AgentPendingInput, AgentTurnRef, AgentUserContent,
};
use talos_error::TalosError;

use super::{ActiveInvocation, ActiveOperation, DefaultAgentHarness};
use talos_agent::{
    AgentAdmission, AgentAdmissionPermit, AgentInputParams, AgentProvider, AgentResult,
    AgentSession, AgentUserActionKind, AgentUserContentKind, SessionTurnResult,
};

pub(super) fn cancels_turn(input: &AgentMessage) -> bool {
    matches!(
        input.user_action_response(),
        Some((
            _,
            talos_types::UserActionResponse::SandboxApproval(
                talos_types::SandboxApprovalDecision::Cancel
            )
        ))
    )
}

impl<P> DefaultAgentHarness<P>
where
    P: AgentProvider,
{
    pub(super) fn work_prompt(
        &self,
        origin: &agent_protocol::AgentInputOrigin,
        input: AgentMessage,
    ) -> AgentResult<AgentMessage> {
        let render = self
            .inner
            .services
            .work_prompt
            .ok_or_else(TalosError::authorization_denied)?;
        render(origin, input)
    }

    /// Reserve one typed User message and return its durable-delivery permit.
    pub async fn submit_input(&self, params: AgentInputParams) -> AgentResult<AgentAdmission> {
        self.validate_session_binding(params.provider_kind, params.bound_agent_id.as_deref())?;
        self.require_capability(self.inner.capabilities.dynamic_input, "dynamicInput")?;
        self.validate_content_capabilities(&params.input)?;
        if params.input.turn_id != params.identity.turn_id {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent input turn_id does not match Agent Turn identity",
            ));
        }
        let invocation = self.running_invocation(&params.identity)?;
        let session = self
            .inner
            .execution_store
            .session_scope(&params.identity.session_id)
            .await?
            .ok_or_else(|| TalosError::internal("Agent input Session has no admission"))?;
        let cached = self
            .inner
            .sessions
            .get(&super::SessionCacheKey::from(&session))
            .map(|s| s.session.clone());
        if let Some(handle) = cached {
            self.require_capability(handle.supports_dynamic_input().await, "dynamicInput")?;
        } else if self.inner.capabilities.native_sessions {
            self.require_capability(false, "dynamicInput")?;
        }
        let command = agent_protocol::AgentExecutionCommand::Input {
            params: Box::new(params),
        };
        if let Some(events) = self
            .inner
            .execution_store
            .admission(&session, &invocation.identity, &command)
            .await?
        {
            return Ok(AgentAdmission {
                events,
                permit: AgentAdmissionPermit::new(async { Ok(()) }),
            });
        }
        self.reserve_input(invocation, command).await
    }

    pub(super) async fn reserve_input(
        &self,
        invocation: ActiveInvocation,
        command: agent_protocol::AgentExecutionCommand,
    ) -> AgentResult<AgentAdmission> {
        let agent_protocol::AgentExecutionCommand::Input { params } = &command else {
            return Err(TalosError::internal("Expected an input command"));
        };
        let steering = self.inner.provider.supports_pending_steering()
            && params.agent_origin.is_none()
            && params.session_input.is_none()
            // An owner-confirmed Side report uses command replay, but remains runtime context.
            && !params.input.is_subagent_report()
            && params.input.user_action_response().is_none()
            && params
                .command
                .as_ref()
                .is_some_and(|c| c.command == talos_types::IdempotentCommand::TurnInput);
        let (events, reservation) = invocation
            .pipeline
            .reserve_input(params.input.clone(), steering)
            .await?;
        if invocation.control.cancellation().is_requested()
            || invocation.input_failure.borrow().is_some()
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::Cancelled,
                "Turn is stopping",
            ));
        }
        if let Some((_, response)) = params.input.user_action_response() {
            let persisted = events.clone();
            let cancel = cancels_turn(&params.input);
            let response = response.clone();
            let permit = AgentAdmissionPermit::new(async move {
                reservation
                    .commit_admitted(&command, persisted, move |reply| {
                        let reply = reply
                            .ok_or_else(|| TalosError::internal("Missing reserved live action"))?;
                        if cancel {
                            // The Harness settles all Run tasks. Never replay Cancel as a tool rejection.
                            invocation.input_failure.send_replace(Some(TalosError::new(
                                talos_error::ErrorCode::Cancelled,
                                "User cancelled the Turn during approval",
                            )));
                            return Ok(());
                        }
                        reply.try_send(response).map_err(|_| {
                            TalosError::new(
                                talos_error::ErrorCode::Cancelled,
                                "Live action receiver stopped",
                            )
                        })
                    })
                    .await
            });
            return Ok(AgentAdmission { events, permit });
        }
        if steering {
            if invocation.input.is_closed() {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Turn input is closed",
                ));
            }
            let persisted = events.clone();
            let permit = AgentAdmissionPermit::new(async move {
                reservation
                    .commit_admitted(&command, persisted, |_| Ok(()))
                    .await
            });
            return Ok(AgentAdmission { events, permit });
        }
        let input = match &params.agent_origin {
            Some(origin) => self.work_prompt(origin, params.input.clone())?,
            None => params.input.clone(),
        };
        let input_failure = invocation.input_failure.clone();
        let deliver = invocation.input.reserve(input, move |result| {
            if let Err(error) = result {
                input_failure.send_if_modified(|failure| {
                    if failure.is_some() {
                        return false;
                    }
                    *failure = Some(error);
                    true
                });
            }
        })?;
        let permit_failure = invocation.input_failure;
        let persisted_events = events.clone();
        let permit = AgentAdmissionPermit::new(async move {
            if let Err(error) = reservation
                .commit_admitted(&command, persisted_events, move |_| {
                    deliver();
                    Ok(())
                })
                .await
            {
                // Reused or cleared keys reject only this reservation. The
                // Provider has not received the input, so its Turn can continue.
                if !error.is_code(talos_error::ErrorCode::IdempotencyConflict)
                    && !talos_store::SqliteExecutionStore::is_duplicate_admission(&error)
                {
                    permit_failure.send_replace(Some(error.clone()));
                }
                return Err(error);
            }
            Ok(())
        });
        Ok(AgentAdmission { events, permit })
    }

    pub(super) fn validate_content_capabilities(&self, input: &AgentMessage) -> AgentResult<()> {
        for block in &input.blocks {
            let AgentMessageBlockContent::UserContent(content) = &block.content else {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Agent input messages may contain only User content blocks",
                ));
            };
            match content {
                AgentUserContent::Text { .. } => {}
                AgentUserContent::SkillSelection { name, path } => {
                    self.require_rich_input_kind(AgentUserContentKind::SkillSelection)?;
                    self.inner.provider.validate_skill_selection(name, path)?;
                }
                AgentUserContent::File { .. } => {
                    self.require_rich_input_kind(AgentUserContentKind::File)?;
                }
                AgentUserContent::Audio { .. } => {
                    self.require_rich_input_kind(AgentUserContentKind::Audio)?;
                }
                AgentUserContent::Video { .. } => {
                    self.require_rich_input_kind(AgentUserContentKind::Video)?;
                }
                AgentUserContent::UserActionResponse { response, .. } => {
                    let kind = match response {
                        talos_types::UserActionResponse::DynamicToolResult(_) => {
                            AgentUserActionKind::DynamicToolResult
                        }
                        talos_types::UserActionResponse::Question(_) => {
                            AgentUserActionKind::Question
                        }
                        talos_types::UserActionResponse::Form(_) => AgentUserActionKind::Form,
                        talos_types::UserActionResponse::ExternalPermission(_) => {
                            AgentUserActionKind::ExternalPermission
                        }
                        talos_types::UserActionResponse::SandboxApproval(_) => {
                            AgentUserActionKind::SandboxApproval
                        }
                    };
                    self.require_user_action_kind(kind)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate_turn_result_capabilities(
        &self,
        result: &SessionTurnResult,
    ) -> AgentResult<()> {
        let SessionTurnResult::WaitingForInput { pending, .. } = result else {
            return Ok(());
        };
        let AgentPendingInput::UserAction { action } = pending.as_ref() else {
            return Ok(());
        };
        let kind = match action.params {
            talos_types::UserActionParams::DynamicToolResult(_) => {
                AgentUserActionKind::DynamicToolResult
            }
            talos_types::UserActionParams::Question(_) => AgentUserActionKind::Question,
            talos_types::UserActionParams::Form(_) => AgentUserActionKind::Form,
            talos_types::UserActionParams::ExternalPermission(_) => {
                AgentUserActionKind::ExternalPermission
            }
            talos_types::UserActionParams::SandboxApproval(_) => {
                AgentUserActionKind::SandboxApproval
            }
        };
        self.require_user_action_kind(kind)
    }

    pub(super) fn require_capability(
        &self,
        supported: bool,
        capability_name: &str,
    ) -> AgentResult<()> {
        if supported {
            return Ok(());
        }
        Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!(
                "provider `{}` does not support capability `{capability_name}`",
                self.inner.key
            ),
        ))
    }

    fn require_rich_input_kind(&self, kind: AgentUserContentKind) -> AgentResult<()> {
        if self.inner.capabilities.rich_input.contains(&kind) {
            return Ok(());
        }
        Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!(
                "provider `{}` does not support capability `richInput`",
                self.inner.key
            ),
        ))
    }

    fn require_user_action_kind(&self, kind: AgentUserActionKind) -> AgentResult<()> {
        if self.inner.capabilities.user_actions.contains(&kind) {
            return Ok(());
        }
        Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!(
                "provider `{}` does not support capability `userAction`",
                self.inner.key
            ),
        ))
    }

    pub(super) fn running_invocation(
        &self,
        identity: &AgentTurnRef,
    ) -> AgentResult<ActiveInvocation> {
        let mut matches = self
            .inner
            .active
            .iter()
            .filter_map(|entry| match entry.value() {
                ActiveOperation::Running(invocation) if invocation.identity == *identity => {
                    Some(invocation.clone())
                }
                _ => None,
            });
        let first = matches.next().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "Agent input targets no live Provider invocation",
            )
        })?;
        if matches.next().is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Agent input targets multiple live invocations",
            ));
        }
        Ok(first)
    }
}
