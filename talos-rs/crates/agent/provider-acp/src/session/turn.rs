//! Native prompt submission, ordered updates and foreground acknowledgements.
use super::*;
use crate::interaction::{self, PermissionResponder};
use std::future::pending;
use talos_agent_api::AgentPendingInput;
use talos_types::{PendingUserAction, UserActionParams, UserActionState};

pub(super) fn observe_v1_end(v1_in_flight: &mut usize, prompt: &mut PromptState) -> bool {
    if *v1_in_flight == 0 {
        return false;
    }
    *v1_in_flight -= 1;
    if *v1_in_flight == 0 {
        *prompt = PromptState::Idle;
    }
    true
}

impl LiveSession {
    // A lost process invalidates the attachment, never the durable binding.
    // A status read may resume observation. Never resubmit a failed prompt.
    pub(super) fn discard_disconnected(state: &mut Option<Self>) {
        state.take_if(|live| live.native.incoming.is_closed() || live.connection.disconnected());
    }

    /// A locally failed or dropped Turn can still receive updates. A rejected
    /// V2 submission has no foreground work and need not send an idle update.
    pub(super) fn require_idle_prompt(&mut self) -> AgentResult<()> {
        use std::task::{Context, Poll, Waker};
        while self.prompt != PromptState::Idle {
            match self.native.incoming.try_recv() {
                Ok(incoming) => self.discard(incoming)?,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    return Err(crate::connection::disconnected())
                }
            }
        }
        if self.prompt == PromptState::Submitted {
            let mut cx = Context::from_waker(Waker::noop());
            if let Some(Poll::Ready(result)) =
                self.response.as_mut().map(|r| r.as_mut().poll(&mut cx))
            {
                self.response = None;
                if result.is_err() {
                    self.prompt = PromptState::Idle;
                }
            }
        }
        if self.prompt != PromptState::Idle {
            return Err(busy());
        }
        self.response = None;
        Ok(())
    }

    pub(super) fn has_available_command(&self, name: &str) -> bool {
        self.available_commands
            .iter()
            .any(|command| command.name().trim_start_matches('/') == name)
    }

    pub(super) fn drain_idle_incoming(&mut self) -> AgentResult<()> {
        while let Ok(incoming) = self.native.incoming.try_recv() {
            match incoming {
                Incoming::Update(update) => self.observe_update(&update),
                Incoming::Interaction(interaction) => {
                    interaction.cancel().map_err(crate::sdk_error)?;
                    return Err(TalosError::new(
                        ErrorCode::ResourceExpired,
                        "ACP resumed an interaction without a live Talos continuation",
                    ));
                }
                Incoming::V1End(_) => {
                    observe_v1_end(&mut self.v1_in_flight, &mut self.prompt);
                }
                Incoming::Overflow => {}
            }
        }
        Ok(())
    }

    // Ignore background-only idle updates until this foreground became active.
    pub(super) fn observe_prompt(&mut self, incoming: &Incoming) -> bool {
        match incoming {
            Incoming::Overflow => {}
            Incoming::V1End(_) => {
                return observe_v1_end(&mut self.v1_in_flight, &mut self.prompt);
            }
            Incoming::Update(update) => match update.as_ref() {
                schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_)) => {
                    if self.prompt != PromptState::Active
                        && !(self.prompt == PromptState::Submitted && self.response.is_none())
                    {
                        return false;
                    }
                    self.prompt = PromptState::Idle;
                }
                schema::SessionUpdate::StateUpdate(
                    schema::StateUpdate::Running(_) | schema::StateUpdate::RequiresAction(_),
                ) => self.prompt = PromptState::Active,
                schema::SessionUpdate::CompactionUpdate(_)
                | schema::SessionUpdate::CompactionSummaryChunk(_)
                | schema::SessionUpdate::AgentMessageChunk(_)
                | schema::SessionUpdate::AgentMessage(_)
                    if self.prompt == PromptState::Submitted =>
                {
                    self.prompt = PromptState::Active;
                }
                _ => {}
            },
            Incoming::Interaction(_) => self.prompt = PromptState::Active,
        }
        true
    }

    pub(super) fn discard(&mut self, incoming: Incoming) -> AgentResult<()> {
        self.observe_prompt(&incoming);
        match incoming {
            Incoming::Update(update) => self.observe_update(&update),
            Incoming::Interaction(interaction) => {
                interaction.cancel().map_err(crate::sdk_error)?;
            }
            Incoming::V1End(_) | Incoming::Overflow => {}
        }
        Ok(())
    }

    pub(super) fn submit(&mut self, prompt: Vec<schema::ContentBlock>) -> AgentResult<()> {
        match &self.native.session {
            Session::V2(session) => {
                self.response = Some(Box::pin(session.send_prompt_blocks(prompt).block_task()));
                if self.prompt == PromptState::Idle {
                    self.prompt = PromptState::Submitted;
                }
            }
            Session::V1(session) => {
                session.submit(prompt).map_err(crate::sdk_error)?;
                self.prompt = PromptState::Active;
                self.v1_in_flight += 1;
            }
        }
        Ok(())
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

    fn request_cancel_without_dropping_response(&mut self) -> AgentResult<()> {
        // Cancel only this native Session's foreground work. The exact interaction
        // belongs to that work; closing the Session would also discard resources
        // that must remain usable by the next Turn.
        let cancelled = self.native.session.cancel_active_work();
        if let Some(delivery) = self.foreground.take().and_then(|fg| fg.delivery) {
            delivery.reject(crate::cancelled());
        }
        if let Some(pending) = self.pending.take().filter(|p| !p.interaction.cancelled()) {
            pending.interaction.cancel().map_err(crate::sdk_error)?;
        }
        cancelled.map_err(crate::sdk_error)
    }

    pub(super) fn request_cancel(&mut self) -> AgentResult<()> {
        let cancelled = self.request_cancel_without_dropping_response();
        self.response = None;
        cancelled
    }

    pub(super) async fn cancel_foreground_until(
        &mut self,
        cancellation: &talos_run_control::Cancellation,
    ) -> AgentResult<()> {
        self.request_cancel_without_dropping_response()?;
        // Waiting ended the old event pipeline. Harness owns its canonical
        // cancellation settlement; consume native cleanup updates without writing
        // them through that closed sink, until the Agent confirms idle.
        while self.prompt != PromptState::Idle {
            let response = async {
                match self.response.as_mut() {
                    Some(response) => response.as_mut().await,
                    None => pending().await,
                }
            };
            tokio::select! {
                biased;
                result = response => {
                    self.response = None;
                    if result.is_err() && self.prompt == PromptState::Submitted {
                        self.prompt = PromptState::Idle;
                    }
                }
                incoming = self.native.incoming.recv() => {
                    let incoming = incoming.ok_or_else(crate::connection::disconnected)?;
                    if matches!(
                        &incoming,
                        Incoming::Update(update)
                            if self.prompt == PromptState::Submitted
                                && matches!(
                                    update.as_ref(),
                                    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(idle))
                                        if idle.stop_reason == Some(schema::StopReason::Cancelled)
                                )
                    ) {
                        self.prompt = PromptState::Idle;
                        if let Incoming::Update(update) = &incoming {
                            self.observe_update(update);
                        }
                    } else {
                        self.discard(incoming)?;
                    }
                }
                _ = cancellation.requested() => {
                    self.response = None;
                    return Err(crate::cancelled());
                }
            }
        }
        self.response = None;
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
            if let Some(result) = foreground.completed(live) {
                return Ok(result);
            }
            let accept_input = input_open && !cancel_sent && live.response.is_none();
            let response = async {
                match live.response.as_mut() {
                    Some(response) => response.as_mut().await,
                    None => pending().await,
                }
            };
            tokio::select! {
                biased;
                _ = cancellation.requested(), if !cancel_sent => {
                    live.native.session.cancel_active_work().map_err(crate::sdk_error)?;
                    if let Some(delivery) = foreground.delivery.take() {
                        delivery.reject(crate::cancelled());
                    }
                    cancel_sent = true;
                }
                _ = session_cancellation.requested(), if !cancel_sent => {
                    live.native.session.cancel_active_work().map_err(crate::sdk_error)?;
                    if let Some(delivery) = foreground.delivery.take() {
                        delivery.reject(crate::cancelled());
                    }
                    cancel_sent = true;
                }
                result = response => {
                    live.response = None;
                    foreground.acknowledge(live, result)?;
                }
                incoming = live.native.incoming.recv() => {
                    let incoming = incoming.ok_or_else(crate::connection::disconnected)?;
                    if let Some(result) = self.receive(live, foreground, turn, incoming).await? {
                        return Ok(result);
                    }
                }
                delivery = turn.input.receive(), if accept_input => {
                    if let Some(delivery) = delivery {
                        if matches!(live.native.session, Session::V1(_)) {
                            if !live.connection.capabilities().dynamic_input {
                                delivery.reject(TalosError::new(ErrorCode::InvalidRequest, "This ACP Agent does not support mid-Turn input"));
                                continue;
                            }
                            if live.v1_in_flight == 0 || live.prompt == PromptState::Idle {
                                delivery.reject(TalosError::new(ErrorCode::Conflict, "ACP Turn has already settled"));
                                continue;
                            }
                        }
                        match prompt::user_input(
                            delivery.input(),
                            &turn.context,
                            &self.provider.attachment_reader,
                            &live.connection.prompt_capabilities(),
                        ).await {
                            Ok(prompt) => {
                                if cancellation.is_requested() || session_cancellation.is_requested() {
                                    delivery.reject(crate::cancelled());
                                    continue;
                                }
                                if matches!(live.native.session, Session::V1(_)) {
                                    if live.v1_in_flight == 0 || live.prompt == PromptState::Idle {
                                        delivery.reject(TalosError::new(ErrorCode::Conflict, "ACP Turn has already settled"));
                                        continue;
                                    }
                                    match live.submit(prompt) {
                                        Ok(()) => {
                                            foreground.completion = None;
                                            delivery.accept();
                                        }
                                        Err(error) => {
                                            delivery.reject(error.clone());
                                            return Err(error);
                                        }
                                    }
                                } else {
                                    foreground.completion = None;
                                    live.submit(prompt)?;
                                    foreground.delivery = Some(delivery);
                                }
                            }
                            Err(error) => delivery.reject(error),
                        }
                    } else {
                        input_open = false;
                    }
                }
            }
        }
    }

    async fn receive(
        &self,
        live: &mut LiveSession,
        foreground: &mut Foreground,
        turn: &SessionTurnParams,
        incoming: Incoming,
    ) -> AgentResult<Option<SessionTurnResult>> {
        if !live.observe_prompt(&incoming) {
            return Ok(None);
        }
        match incoming {
            Incoming::Overflow => {
                return Err(TalosError::new(
                    ErrorCode::ProviderUnavailable,
                    "ACP Session event queue overflow",
                ));
            }
            Incoming::V1End(result) => {
                foreground.record_v1_end(result.map_err(crate::sdk_error));
                if live.v1_in_flight > 0 {
                    return Ok(None);
                }
                let idle = foreground
                    .v1_terminal
                    .take()
                    .expect("V1 terminal outcome")?;
                return foreground
                    .output
                    .update(
                        None,
                        schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(idle)),
                    )
                    .await;
            }
            Incoming::Update(update) => {
                let update = *update;
                foreground.boundary.observe(&update);
                let echoed = match &update {
                    schema::SessionUpdate::UserMessage(message) => {
                        Some(message.message_id.to_string())
                    }
                    schema::SessionUpdate::UserMessageChunk(chunk) => {
                        Some(chunk.message_id.to_string())
                    }
                    _ => None,
                };
                if let Some(id) = echoed {
                    if foreground.awaiting_steer_echo.as_deref() == Some(id.as_str()) {
                        foreground.awaiting_steer_echo = None;
                        foreground.completion = None;
                    }
                    foreground.echoes.insert(id);
                }
                if live.prompt == PromptState::Active {
                    foreground.completion = None;
                }
                if let Some(result) = foreground
                    .output
                    .update(Some((&self.provider, &self.context)), update)
                    .await?
                {
                    foreground.completion = Some(result);
                }
            }
            Incoming::Interaction(interaction) => {
                let interaction = *interaction;
                if self.is_cancelled(&turn.control) || interaction.cancelled() {
                    interaction.cancel().map_err(crate::sdk_error)?;
                    return Ok(None);
                }
                let (id, call_id, params, update) = match &interaction {
                    Interaction::Permission { request, responder } => {
                        let (call_id, update) = match &request.subject {
                            Some(schema::RequestPermissionSubject::ToolCall(subject)) => (
                                Some(subject.tool_call.tool_call_id.to_string()),
                                // Only V2 defines the permission subject as a tool update.
                                // V1 may request approval without ever starting a tool.
                                matches!(responder, PermissionResponder::V2(_)).then(|| {
                                    schema::SessionUpdate::ToolCallUpdate(subject.tool_call.clone())
                                }),
                            ),
                            _ => (None, None),
                        };
                        (
                            responder.id(),
                            call_id,
                            UserActionParams::ExternalPermission(interaction::request_params(
                                request,
                            )),
                            update,
                        )
                    }
                    Interaction::Form {
                        interaction: form,
                        call_id,
                        responder,
                    } => (responder.id(), call_id.clone(), form.action_params(), None),
                };
                if let Some(update) = update {
                    foreground.boundary.observe(&update);
                    foreground.output.update(None, update).await?;
                }
                // An admitted input must settle before Harness can suspend this Turn.
                if foreground.delivery.is_some() {
                    let response = live.response.take().expect("submitted delivery");
                    let cancellation = turn.control.cancellation();
                    let accepted = tokio::select! {
                        result = response => foreground.acknowledge(live, result),
                        _ = cancellation.requested() => Err(crate::cancelled()),
                    };
                    if let Err(error) = accepted {
                        let _ = interaction.cancel();
                        return Err(error);
                    }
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
    fn record_v1_end(&mut self, outcome: AgentResult<schema::IdleStateUpdate>) {
        match (&mut self.v1_terminal, outcome) {
            (None, next) => self.v1_terminal = Some(next),
            (Some(Err(_)), _) => {}
            (Some(Ok(_)), Err(err)) => self.v1_terminal = Some(Err(err)),
            (Some(Ok(prev)), Ok(next)) => {
                let usage = next.usage.or_else(|| prev.usage.take());
                let keep_prev_reason = matches!(
                    prev.stop_reason,
                    Some(schema::StopReason::Error(_) | schema::StopReason::Cancelled)
                ) && matches!(
                    next.stop_reason,
                    None | Some(schema::StopReason::EndTurn | schema::StopReason::Refusal)
                );
                if !keep_prev_reason {
                    prev.stop_reason = next.stop_reason;
                }
                prev.usage = usage;
            }
        }
    }

    fn acknowledge(
        &mut self,
        live: &mut LiveSession,
        result: Result<schema::PromptResponse, Error>,
    ) -> AgentResult<()> {
        match result {
            Ok(accepted) => {
                let id = accepted.message_id.to_string();
                self.latest_message = Some(id.clone());
                if let Some(delivery) = self.delivery.take() {
                    if !self.echoes.contains(&id) {
                        self.completion = None;
                        self.awaiting_steer_echo = Some(id);
                    }
                    delivery.accept();
                }
            }
            Err(error) => {
                if live.prompt == PromptState::Submitted {
                    live.prompt = PromptState::Idle;
                }
                let error = crate::sdk_error(error);
                if let Some(delivery) = self.delivery.take() {
                    delivery.reject(error.clone());
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn completed(&self, live: &LiveSession) -> Option<SessionTurnResult> {
        if live.response.is_some() || live.prompt != PromptState::Idle {
            return None;
        }
        self.echoes.get(self.latest_message.as_ref()?)?;
        self.completion.clone()
    }
}
