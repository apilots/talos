//! Project prompt events and settle Talos input deliveries.
use super::*;
use crate::connection::prompt::{permission_update, settled, Event, Submission};
use crate::interaction;
use talos_agent_api::AgentPendingInput;
use talos_run_control::Cancellation;
use talos_types::{PendingUserAction, UserActionParams, UserActionState};

impl LiveSession {
    pub(super) fn discard_disconnected(state: &mut Option<Self>) {
        state.take_if(|live| {
            live.native.disconnected()
                || live.connection.disconnected()
                || live.idle_close_completed()
        });
    }

    pub(super) fn require_idle_prompt(&mut self) -> AgentResult<()> {
        if self.idle_close.is_some() {
            return Err(busy());
        }
        self.prompt.abandon();
        while !self.prompt.is_idle() {
            let Some(event) = self.prompt.try_next(&mut self.native) else {
                return Err(busy());
            };
            self.discard(event)?;
        }
        Ok(())
    }

    pub(super) fn has_available_command(&self, name: &str) -> bool {
        self.available_commands
            .iter()
            .any(|command| command.name().trim_start_matches('/') == name)
    }

    pub(super) fn drain_idle_incoming(&mut self) -> AgentResult<()> {
        while let Some(update) = self.native.try_background_update()? {
            self.observe_update(&update);
        }
        Ok(())
    }

    fn discard(&mut self, event: AgentResult<Event>) -> AgentResult<()> {
        match event {
            Ok(Event::Update(update)) => self.observe_update(&update),
            Ok(Event::Interaction(interaction)) => {
                interaction.cancel().map_err(crate::sdk_error)?
            }
            Err(error) if !self.prompt.is_idle() => return Err(error),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn submit(&mut self, blocks: Vec<schema::ContentBlock>) -> AgentResult<Submission> {
        self.prompt.submit(
            &self.native.session,
            blocks,
            crate::connection::prompt::UserEcho::Required,
        )
    }

    pub(super) async fn next_prompt(
        &mut self,
        cancellation: &Cancellation,
        session: &Cancellation,
        cancel_sent: &mut bool,
    ) -> AgentResult<Event> {
        tokio::select! {
            biased;
            _ = cancellation.requested(), if !*cancel_sent => (),
            _ = session.requested(), if !*cancel_sent => (),
            event = self.prompt.next(&mut self.native) => return event,
        }
        self.native
            .session
            .cancel_active_work()
            .map_err(crate::sdk_error)?;
        *cancel_sent = true;
        Ok(Event::CancellationSent)
    }

    pub(super) fn require_pending(
        &self,
        action_id: &str,
        conflict_msg: &'static str,
    ) -> AgentResult<&PendingInteraction> {
        let pending = self.pending.as_ref().ok_or_else(expired_continuation)?;
        if pending.action_id != action_id {
            return Err(invalid_action_mismatch(conflict_msg));
        }
        Ok(pending)
    }

    pub(super) fn resume_interaction(
        &mut self,
        turn: &SessionTurnParams,
        cwd: &std::path::Path,
        session_control: &AgentOperationControl,
    ) -> AgentResult<()> {
        if turn.control.cancellation().is_requested()
            || session_control.cancellation().is_requested()
        {
            return Err(crate::cancelled());
        }
        self.binding.require_cwd(cwd)?;
        let foreground = self.foreground.as_mut().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceExpired,
                "ACP foreground continuation is no longer live",
            )
        })?;
        foreground.output.rebind(turn.events.clone())?;
        let pending = self.pending.as_ref().expect("validated interaction");
        if pending.interaction.cancelled() {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "ACP Agent cancelled the pending interaction",
            ));
        }
        let response = pending
            .interaction
            .response(&pending.action_id, &turn.initial_input)?;
        self.pending
            .take()
            .expect("validated interaction")
            .interaction
            .respond(response)
            .map_err(crate::sdk_error)
    }

    pub(super) fn request_cancel(&mut self) -> AgentResult<()> {
        let cancelled = self.native.session.cancel_active_work();
        self.prompt.abandon();
        if let Some(delivery) = self.foreground.take().and_then(|fg| fg.delivery) {
            delivery.reject(crate::cancelled());
        }
        if let Some(pending) = self.pending.take().filter(|p| !p.interaction.cancelled()) {
            pending.interaction.cancel().map_err(crate::sdk_error)?;
        }
        cancelled.map_err(crate::sdk_error)
    }

    pub(super) async fn cancel_foreground_until(
        &mut self,
        cancellation: &Cancellation,
    ) -> AgentResult<()> {
        self.request_cancel()?;
        while !self.prompt.is_idle() {
            tokio::select! {
                event = self.prompt.next(&mut self.native) => self.discard(event)?,
                _ = cancellation.requested() => return Err(crate::cancelled()),
            }
        }
        Ok(())
    }

    pub(super) async fn cancel_foreground(
        &mut self,
        control: &AgentOperationControl,
    ) -> AgentResult<()> {
        self.cancel_foreground_until(&control.cancellation()).await
    }
}

impl AcpSession {
    pub(super) async fn execute(
        &self,
        live: &mut LiveSession,
        foreground: &mut Foreground,
        turn: &mut SessionTurnParams,
    ) -> AgentResult<SessionTurnResult> {
        let cancellation = turn.control.cancellation();
        let session_cancellation = self.control.cancellation();
        let mut cancel_sent = false;
        let mut input_open = true;
        loop {
            let accept_input = input_open && !cancel_sent && live.prompt.can_receive_input();
            tokio::select! {
                biased;
                event = live.next_prompt(&cancellation, &session_cancellation, &mut cancel_sent) => {
                    match self.receive(live, foreground, turn, event).await {
                        Ok(Some(result)) => return Ok(result),
                        Ok(None) => (),
                        Err(error) => {
                            let error = foreground.output.turn_error(error);
                            foreground.reject(error.clone());
                            return Err(error);
                        }
                    }
                }
                delivery = turn.input.receive(), if accept_input => {
                    let Some(delivery) = delivery else { input_open = false; continue };
                    if let Some(result) = self.handle_dynamic_input(live, foreground, turn, delivery).await? {
                        return Ok(result);
                    }
                }
            }
        }
    }

    async fn handle_dynamic_input(
        &self,
        live: &mut LiveSession,
        foreground: &mut Foreground,
        turn: &SessionTurnParams,
        delivery: SessionTurnInputDelivery,
    ) -> AgentResult<Option<SessionTurnResult>> {
        if !live.connection.capabilities().dynamic_input {
            delivery.reject(TalosError::new(
                ErrorCode::InvalidRequest,
                "This ACP Agent does not support mid-Turn input",
            ));
            return Ok(None);
        }
        let blocks = match prompt::user_input(
            delivery.input(),
            &turn.context,
            &self.provider,
            &live.connection.prompt_capabilities(),
        )
        .await
        {
            Ok((mut blocks, skills)) => {
                if let Some(skills) = skills {
                    prompt::append_context(
                        &mut blocks,
                        skills,
                        &live.connection.prompt_capabilities(),
                    );
                }
                blocks
            }
            Err(error) => {
                delivery.reject(error);
                return Ok(None);
            }
        };
        // Attachment reads may have allowed the last response to queue.
        while let Some(event) = live.prompt.try_next(&mut live.native) {
            match self.receive(live, foreground, turn, event).await {
                Ok(None) => (),
                Ok(Some(result)) => {
                    delivery.reject(settled());
                    return Ok(Some(result));
                }
                Err(error) => {
                    let error = foreground.output.turn_error(error);
                    delivery.reject(error.clone());
                    return Err(error);
                }
            }
        }
        // A failure before admission belongs to this delivery, not to earlier work.
        let submission = if self.is_cancelled(&turn.control) {
            Err(crate::cancelled())
        } else {
            live.prompt
                .check_steering()
                .and_then(|()| live.submit(blocks))
        };
        match submission {
            Ok(Submission::Accepted) => delivery.accept(),
            Ok(Submission::AwaitingAck) => foreground.delivery = Some(delivery),
            Err(error) => delivery.reject(foreground.output.turn_error(error)),
        }
        Ok(None)
    }

    async fn receive(
        &self,
        live: &mut LiveSession,
        foreground: &mut Foreground,
        turn: &SessionTurnParams,
        event: AgentResult<Event>,
    ) -> AgentResult<Option<SessionTurnResult>> {
        match event? {
            Event::CancellationSent => foreground.reject(crate::cancelled()),
            Event::Acknowledged => foreground.accept(),
            Event::Completed(idle) => {
                return foreground
                    .output
                    .update(
                        None,
                        schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(idle)),
                    )
                    .await
            }
            Event::Update(update) => {
                if self.is_primary() {
                    validate_primary_update(&update)?;
                }
                foreground.boundary.observe(&update);
                foreground
                    .output
                    .update(Some((&self.provider, &self.context)), *update)
                    .await?;
            }
            Event::Interaction(interaction) => {
                let interaction = *interaction;
                if self.is_cancelled(&turn.control) || interaction.cancelled() {
                    interaction.cancel().map_err(crate::sdk_error)?;
                    return Ok(None);
                }
                if self.is_primary() && matches!(interaction, Interaction::Permission { .. }) {
                    let _ = interaction.deny_permission();
                    return Err(TalosError::new(
                        ErrorCode::PermissionDenied,
                        "Primary ACP Session denied execution permission request",
                    ));
                }
                let (id, call_id, params) = match &interaction {
                    Interaction::Permission { request, responder } => {
                        let call_id = match &request.subject {
                            Some(schema::RequestPermissionSubject::ToolCall(subject)) => {
                                Some(subject.tool_call.tool_call_id.to_string())
                            }
                            _ => None,
                        };
                        (
                            responder.id(),
                            call_id,
                            UserActionParams::ExternalPermission(interaction::request_params(
                                request,
                            )),
                        )
                    }
                    Interaction::Form {
                        interaction: form,
                        call_id,
                        responder,
                    } => (responder.id(), call_id.clone(), form.action_params()),
                };
                if let Some(update) = permission_update(&interaction) {
                    foreground.boundary.observe(&update);
                    foreground.output.update(None, update).await?;
                }
                // An admitted input must settle before Harness can suspend this Turn.
                if foreground.delivery.is_some() {
                    let cancellation = turn.control.cancellation();
                    let session = self.control.cancellation();
                    let accepted = tokio::select! {
                        result = live.prompt.acknowledge() => result,
                        _ = cancellation.requested() => Err(crate::cancelled()),
                        _ = session.requested() => Err(crate::cancelled()),
                    };
                    if let Err(error) = accepted {
                        let _ = interaction.cancel();
                        return Err(error);
                    }
                    foreground.accept();
                }
                let action_id = format!("acp:{}:{}", turn.context.turn_id, id);
                let call_id = call_id.unwrap_or_else(|| action_id.clone());
                live.pending = Some(PendingInteraction {
                    action_id: action_id.clone(),
                    interaction,
                });
                return Ok(Some(SessionTurnResult::WaitingForInput {
                    pending: Box::new(AgentPendingInput::UserAction {
                        action: PendingUserAction {
                            action_id: action_id.clone(),
                            item_id: foreground.output.tool_block_id(&call_id),
                            call_id,
                            state: UserActionState::Pending,
                            params,
                        },
                    }),
                    continuation: AgentContinuationRef {
                        opaque_id: action_id,
                    },
                }));
            }
        }
        Ok(None)
    }
}

impl Foreground {
    fn accept(&mut self) {
        if let Some(delivery) = self.delivery.take() {
            delivery.accept();
        }
    }
    fn reject(&mut self, error: TalosError) {
        if let Some(delivery) = self.delivery.take() {
            delivery.reject(error);
        }
    }
}

pub(super) fn validate_primary_update(update: &schema::SessionUpdate) -> AgentResult<()> {
    use schema::SessionUpdate::*;
    match update {
        ToolCallUpdate(_)
        | ToolCallContentChunk(_)
        | TerminalUpdate(_)
        | TerminalOutputChunk(_) => Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Primary ACP Session rejected native tool execution",
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
#[path = "turn_tests.rs"]
mod tests;
