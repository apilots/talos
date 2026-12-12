use std::collections::BTreeSet;
use std::future::pending;
use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::v2::schema;
use agent_client_protocol::Error;
use agent_protocol::TurnFileScope;
use talos_agent::{
    AgentFuture, AgentOperationControl, AgentResult, AgentSession, AgentSessionContext,
    SessionCompactionParams, SessionCompactionResult, SessionTurnInputDelivery, SessionTurnParams,
    SessionTurnResult,
};
use talos_agent_api::{AgentContinuationRef, AgentMessageStatus, AgentPendingInput};
use talos_error::{ErrorCode, TalosError};
use talos_types::{PendingUserAction, UserActionParams, UserActionState};
use tokio::sync::Mutex;

use crate::binding::Binding;
use crate::connection::{Handle, Incoming, NativeSession, Session};
use crate::interaction::{Interaction, PermissionResponder};
use crate::output::TurnOutput;
use crate::{binding, configuration, input, interaction, ProviderInner};

/// A Talos Session can maintain its local binding without attaching to ACP.
pub struct AcpSession {
    context: AgentSessionContext,
    control: AgentOperationControl,
    provider: Arc<ProviderInner>,
    binding_file: PathBuf,
    live: Mutex<Option<LiveSession>>,
}

struct LiveSession {
    connection: Handle,
    binding: Binding,
    native: NativeSession,
    foreground: Option<Foreground>,
    pending: Option<PendingInteraction>,
    prompt: PromptState,
    // Keep the V2 acceptance across a forced drop. Rejection may be the only reply.
    response: Option<AgentFuture<'static, Result<schema::PromptResponse, Error>>>,
}

#[derive(PartialEq, Eq)]
enum PromptState {
    Idle,
    Submitted,
    Active,
}

struct PendingInteraction {
    action_id: String,
    interaction: Interaction,
}

/// SDK submission identity and the last observed foreground activity.
/// Acceptance, user echoes and completion can arrive in either order.
struct Foreground {
    output: TurnOutput,
    boundary: crate::native::TurnBoundary,
    delivery: Option<SessionTurnInputDelivery>,
    latest_message: Option<String>,
    echoes: BTreeSet<String>,
    completion: Option<SessionTurnResult>,
}

/// Dropping a cancelled/failed Turn must not leave native foreground work
/// running after Harness force-aborts its task. Waiting keeps that work alive.
struct CancelOnDrop {
    session: Session,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.session.cancel_active_work();
        }
    }
}

impl LiveSession {
    // A lost process invalidates the attachment, never the durable binding.
    // Only a new explicit Turn may resume it. Never resubmit a failed prompt.
    fn discard_disconnected(state: &mut Option<Self>) {
        state.take_if(|live| live.native.incoming.is_closed());
    }

    /// A locally failed or dropped Turn can still receive updates. A rejected
    /// V2 submission has no foreground work and need not send an idle update.
    fn require_idle_prompt(&mut self) -> AgentResult<()> {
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

    // Ignore background-only idle updates until this foreground became active.
    fn observe_prompt(&mut self, incoming: &Incoming) -> bool {
        match incoming {
            Incoming::V1End(_) => self.prompt = PromptState::Idle,
            Incoming::Update(update) => match update.as_ref() {
                schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_)) => {
                    if self.prompt != PromptState::Active {
                        return false;
                    }
                    self.prompt = PromptState::Idle;
                }
                schema::SessionUpdate::StateUpdate(
                    schema::StateUpdate::Running(_) | schema::StateUpdate::RequiresAction(_),
                ) => self.prompt = PromptState::Active,
                _ => {}
            },
            Incoming::Interaction(_) => self.prompt = PromptState::Active,
        }
        true
    }

    fn discard(&mut self, incoming: Incoming) -> AgentResult<()> {
        self.observe_prompt(&incoming);
        if let Incoming::Interaction(interaction) = incoming {
            interaction.cancel().map_err(crate::sdk_error)?;
        }
        Ok(())
    }

    fn submit(&mut self, prompt: Vec<schema::ContentBlock>) -> AgentResult<()> {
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
            }
        }
        Ok(())
    }

    fn resume_interaction(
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

    async fn cancel_foreground(&mut self, control: &AgentOperationControl) -> AgentResult<()> {
        // Cancel only this native Session's foreground work. The exact interaction
        // belongs to that work; closing the Session would also discard resources
        // that must remain usable by the next Turn.
        let cancelled = self.native.session.cancel_active_work();
        self.response = None;
        if let Some(delivery) = self.foreground.take().and_then(|fg| fg.delivery) {
            delivery.reject(crate::cancelled());
        }
        if let Some(pending) = self.pending.take() {
            pending.interaction.cancel().map_err(crate::sdk_error)?;
        }
        cancelled.map_err(crate::sdk_error)?;
        let cancellation = control.cancellation();
        // Waiting ended the old event pipeline. Harness owns its canonical
        // cancellation settlement; consume native cleanup updates without writing
        // them through that closed sink, until the Agent confirms idle.
        while self.prompt != PromptState::Idle {
            tokio::select! {
                incoming = self.native.incoming.recv() => self.discard(incoming.ok_or_else(crate::connection::disconnected)?)?,
                _ = cancellation.requested() => return Err(crate::cancelled()),
            }
        }
        Ok(())
    }
}

fn busy() -> TalosError {
    TalosError::new(ErrorCode::Conflict, "Native Session is busy")
}

impl AcpSession {
    pub(crate) fn new(
        context: AgentSessionContext,
        control: AgentOperationControl,
        provider: Arc<ProviderInner>,
    ) -> Self {
        let binding_file = binding::path(&provider.state_root, &provider.provider_id, &context);
        Self {
            context,
            control,
            provider,
            binding_file,
            live: Mutex::new(None),
        }
    }

    /// Native replay requires an exclusive attachment. Never detach a live
    /// foreground, approval, or Session with background work.
    async fn detach_for_replay(
        &self,
    ) -> AgentResult<tokio::sync::MutexGuard<'_, Option<LiveSession>>> {
        let mut state = self.live.try_lock().map_err(|_| busy())?;
        LiveSession::discard_disconnected(&mut state);
        if let Some(live) = state.as_mut() {
            if live.foreground.is_some()
                || live
                    .connection
                    .work(&live.binding.session_id)
                    .is_some_and(|work| work.lock().unwrap().has_active())
            {
                return Err(busy());
            }
            live.require_idle_prompt()?;
            live.native
                .session
                .close()
                .await
                .map_err(crate::sdk_error)?;
            state.take();
        }
        Ok(state)
    }

    async fn ensure_native(&self, turn: &SessionTurnParams) -> AgentResult<LiveSession> {
        let cwd = turn
            .context
            .working_directory
            .clone()
            .unwrap_or_else(|| self.context.workspace.root.clone());
        if !cwd.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidPath,
                "ACP working directory must be absolute",
            ));
        }
        let prior = Binding::load(&self.binding_file)?;
        if let Some(binding) = &prior {
            binding.require_cwd(&cwd)?;
        }
        let cancellation = turn.control.cancellation();
        let connection = tokio::select! {
            biased;
            _ = cancellation.requested() => return Err(crate::cancelled()),
            connection = self.provider.handle() => connection?,
        };
        let native = match &prior {
            Some(binding) => connection.resume(&binding.session_id, &cwd).await?,
            None => connection.create(&cwd).await?,
        };
        let binding =
            prior.unwrap_or_else(|| Binding::new(cwd, native.session.session_id().to_string()));
        if let Err(error) = binding.save(&self.binding_file) {
            let _ = native.session.close().await;
            return Err(error);
        }
        Ok(LiveSession {
            connection,
            binding,
            native,
            foreground: None,
            pending: None,
            prompt: PromptState::Idle,
            response: None,
        })
    }

    async fn execute(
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
            let accept_input = input_open && live.response.is_none();
            let response = async {
                match live.response.as_mut() {
                    Some(response) => response.as_mut().await,
                    None => pending().await,
                }
            };
            tokio::select! {
                result = response => {
                    live.response = None;
                    match result {
                        Ok(accepted) => {
                            let id = accepted.message_id.to_string();
                            foreground.latest_message = Some(id);
                            if let Some(delivery) = foreground.delivery.take() {
                                delivery.accept();
                            }
                        }
                        Err(error) => {
                            if live.prompt == PromptState::Submitted {
                                live.prompt = PromptState::Idle;
                            }
                            let error = crate::sdk_error(error);
                            if let Some(delivery) = foreground.delivery.take() {
                                delivery.reject(error.clone());
                            }
                            return Err(error);
                        }
                    }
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
                            delivery.reject(TalosError::new(ErrorCode::InvalidRequest, "This ACP Agent does not support mid-Turn input"));
                            continue;
                        }
                        let scope = file_scope(turn);
                        match input::prompt(
                            delivery.input(),
                            || (self.provider.attachment_reader)(&self.context),
                            &scope,
                            &live.connection.prompt_capabilities(),
                        ).await {
                            Ok(prompt) => {
                                foreground.completion = None;
                                live.submit(prompt)?;
                                foreground.delivery = Some(delivery);
                            }
                            Err(error) => delivery.reject(error),
                        }
                    } else {
                        input_open = false;
                    }
                }
                _ = cancellation.requested(), if !cancel_sent => {
                    live.native.session.cancel_active_work().map_err(crate::sdk_error)?;
                    cancel_sent = true;
                }
                _ = session_cancellation.requested(), if !cancel_sent => {
                    live.native.session.cancel_active_work().map_err(crate::sdk_error)?;
                    cancel_sent = true;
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
            Incoming::V1End(result) => {
                let idle = result.map_err(crate::sdk_error)?;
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
                if interaction.cancelled() {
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
                        question,
                        call_id,
                        responder,
                        ..
                    } => (
                        responder.id().to_string(),
                        call_id.clone(),
                        UserActionParams::Question(question.clone()),
                        None,
                    ),
                };
                if let Some(update) = update {
                    foreground.boundary.observe(&update);
                    foreground.output.update(None, update).await?;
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
                            call_id,
                            item_id: None,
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

impl AgentSession for AcpSession {
    fn has_live_continuation(&self, continuation: &AgentContinuationRef) -> AgentResult<bool> {
        let mut state = self.live.try_lock().map_err(|_| busy())?;
        LiveSession::discard_disconnected(&mut state);
        Ok(state
            .as_ref()
            .and_then(|live| live.pending.as_ref())
            .is_some_and(|pending| pending.action_id == continuation.opaque_id))
    }

    async fn activity(
        &self,
        action: talos_types::SessionActivityAction,
    ) -> AgentResult<talos_types::SessionActivityResponse> {
        use talos_types::{SessionActivityAction as Action, SessionActivityResponse as Response};
        if action == Action::AccountStatus {
            return Ok(Response::AccountStatus {
                status: crate::account::status(&self.provider.handle().await?).await?,
            });
        }
        if action == Action::NativeHistory {
            let connection = self.provider.handle().await?;
            if !connection.capabilities().native_history {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "This Agent cannot replay native history",
                ));
            }
            let _exclusive = self.detach_for_replay().await?;
            return Ok(Response::NativeHistory {
                messages: crate::native::history(&connection, &self.binding_file).await?,
            });
        }
        let binding = Binding::load(&self.binding_file)?.ok_or_else(|| {
            TalosError::new(ErrorCode::ResourceNotFound, "No native Session binding")
        })?;
        // A new process cannot observe or cancel work from a lost attachment.
        let detached =
            || TalosError::new(ErrorCode::ResourceExpired, "Native Session is not attached");
        let connection = self.provider.existing_handle().await.ok_or_else(detached)?;
        let v2 = connection.v2()?;
        let work = connection.work(&binding.session_id).ok_or_else(detached)?;
        if let Action::CancelWork { kind, id } = action {
            crate::work::cancel(&work, v2, &binding.session_id.into(), kind, &id).await?;
            let item = work
                .lock()
                .unwrap()
                .items()?
                .into_iter()
                .find(|item| item.kind == kind && item.id == id)
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ResourceExpired,
                        "Native work is no longer available",
                    )
                })?;
            return Ok(Response::CancelWork { item });
        }
        let items = work.lock().unwrap().items()?;
        Ok(Response::BackgroundWork { items })
    }

    async fn fork(&self, target: &AgentSessionContext, at_turn_id: &str) -> AgentResult<()> {
        let connection = self.provider.handle().await?;
        if !connection.can_fork() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP Agent does not support session/fork",
            ));
        }
        let _exclusive = self.detach_for_replay().await?;
        let target = binding::path(
            &self.provider.state_root,
            &self.provider.provider_id,
            target,
        );
        crate::native::fork(&connection, &self.binding_file, &target, at_turn_id).await
    }

    async fn turn(&self, mut turn: SessionTurnParams) -> AgentResult<SessionTurnResult> {
        if turn.context.session != self.context {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "ACP Turn targets another bound Session",
            ));
        }
        if turn.continuation.is_none()
            && (turn.control.cancellation().is_requested()
                || self.control.cancellation().is_requested())
        {
            return Err(crate::cancelled());
        }
        // Reuse Workspace bootstrap before the native Session receives its cwd.
        let workspace_context = if turn.continuation.is_none() {
            Some(
                input::workspace_context(&turn.context, self.provider.memory_reader.as_ref())
                    .await?,
            )
        } else {
            None
        };
        let mut state = self.live.lock().await;
        LiveSession::discard_disconnected(&mut state);
        if state.is_none() {
            if turn.continuation.is_some() {
                return Err(TalosError::new(
                    ErrorCode::ResourceExpired,
                    "ACP interaction continuation is no longer live",
                ));
            }
            *state = Some(self.ensure_native(&turn).await?);
        }
        let live = state.as_mut().expect("native Session");
        let cwd = turn
            .context
            .working_directory
            .as_deref()
            .unwrap_or(&self.context.workspace.root);
        let mut foreground = if let Some(continuation) = &turn.continuation {
            let pending = live.pending.as_ref().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceExpired,
                    "ACP interaction continuation is no longer live",
                )
            })?;
            if continuation.opaque_id != pending.action_id {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "ACP continuation targets another pending action",
                ));
            }
            if let Err(error) = live.resume_interaction(&turn, cwd, &self.control) {
                // Harness settles an admitted reply failure as terminal. Preserve
                // that error even if the native connection also fails to cancel.
                let _ = live.cancel_foreground(&turn.control).await;
                return Err(error);
            }
            live.foreground.take().expect("resumed foreground")
        } else {
            if live.foreground.is_some() || live.pending.is_some() {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "ACP Session is waiting for its pending Turn input",
                ));
            }
            live.require_idle_prompt()?;
            live.binding.require_cwd(cwd)?;
            configuration::apply(
                &live.native,
                &turn.context.model_selection,
                &self.provider.provider_id,
            )
            .await?;
            let mut prompt = input::prompt(
                &turn.initial_input,
                || (self.provider.attachment_reader)(&self.context),
                &file_scope(&turn),
                &live.connection.prompt_capabilities(),
            )
            .await?;
            prompt.insert(0, workspace_context.expect("new Turn Workspace context"));
            // Session setup and configuration responses use SDK ordered callbacks.
            // All preceding replay/state updates are already queued here; discard
            // that prefix before publishing this Turn's prompt, not after its echo.
            while let Ok(incoming) = live.native.incoming.try_recv() {
                if let Incoming::Interaction(interaction) = incoming {
                    interaction.cancel().map_err(crate::sdk_error)?;
                    return Err(TalosError::new(
                        ErrorCode::ResourceExpired,
                        "ACP resumed an interaction without a live Talos continuation",
                    ));
                }
            }
            live.submit(prompt)?;
            Foreground {
                output: TurnOutput::new(turn.events.clone()),
                boundary: Default::default(),
                delivery: None,
                latest_message: None,
                echoes: BTreeSet::new(),
                completion: None,
            }
        };
        let mut cancel_guard = CancelOnDrop {
            session: live.native.session.clone(),
            armed: true,
        };
        let result = self.execute(live, &mut foreground, &mut turn).await;
        cancel_guard.armed = live.prompt != PromptState::Idle;
        match &result {
            Ok(SessionTurnResult::WaitingForInput { .. }) => {
                foreground.output.suspend();
                live.foreground = Some(foreground);
                cancel_guard.armed = false;
            }
            Ok(SessionTurnResult::Completed { .. }) => {
                foreground
                    .output
                    .finish(AgentMessageStatus::Completed)
                    .await?;
                if live.connection.can_fork() {
                    foreground.boundary.record(
                        &mut live.binding,
                        &self.binding_file,
                        &turn.context.turn_id,
                    )?;
                }
                cancel_guard.armed = false;
            }
            Err(error) => {
                foreground
                    .output
                    .finish(if error.is_code(ErrorCode::Cancelled) {
                        AgentMessageStatus::Cancelled
                    } else {
                        AgentMessageStatus::Failed
                    })
                    .await?;
            }
        }
        result
    }

    async fn compact(
        &self,
        _params: SessionCompactionParams,
    ) -> AgentResult<SessionCompactionResult> {
        Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "This ACP Agent does not support explicit context compaction",
        ))
    }

    async fn cancel_waiting(
        &self,
        continuation: AgentContinuationRef,
        control: AgentOperationControl,
    ) -> AgentResult<()> {
        let cancellation = control.cancellation();
        if cancellation.is_requested() {
            return Err(crate::cancelled());
        }
        let mut state = self.live.lock().await;
        LiveSession::discard_disconnected(&mut state);
        let live = state.as_mut().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceExpired,
                "ACP waiting continuation is no longer live",
            )
        })?;
        let pending = live.pending.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceExpired,
                "ACP interaction continuation is no longer live",
            )
        })?;
        if pending.action_id != continuation.opaque_id {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "ACP cancellation targets another pending action",
            ));
        }
        live.cancel_foreground(&control).await
    }

    async fn clear(&self, control: AgentOperationControl) -> AgentResult<()> {
        self.close(control).await?;
        talos_fs::remove_file(&self.binding_file)
    }

    async fn close(&self, control: AgentOperationControl) -> AgentResult<()> {
        let mut state = self.live.lock().await;
        LiveSession::discard_disconnected(&mut state);
        if let Some(live) = state.as_mut() {
            let cancellation = control.cancellation();
            tokio::select! {
                result = live.native.session.close() => { result.map_err(crate::sdk_error)?; },
                _ = cancellation.requested() => return Err(crate::cancelled()),
            }
            state.take();
        }
        Ok(())
    }
}

impl Foreground {
    fn completed(&self, live: &LiveSession) -> Option<SessionTurnResult> {
        if live.response.is_some() || live.prompt != PromptState::Idle {
            return None;
        }
        self.echoes.get(self.latest_message.as_ref()?)?;
        self.completion.clone()
    }
}

fn file_scope(turn: &SessionTurnParams) -> TurnFileScope {
    TurnFileScope {
        owner_user_id: turn.context.session.workspace.user_id.clone(),
        project_id: turn.context.project_id.clone(),
    }
}
