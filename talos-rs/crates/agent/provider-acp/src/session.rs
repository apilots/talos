use std::collections::BTreeSet;
use std::future::{pending, Future};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use agent_client_protocol::v2::{schema, ActiveSession};
use agent_client_protocol::{Agent, Error};
use agent_protocol::TurnFileScope;
use talos_agent::{
    AgentOperationControl, AgentResult, AgentSession, AgentSessionContext, SessionCompactionParams,
    SessionCompactionResult, SessionTurnInputDelivery, SessionTurnParams, SessionTurnResult,
};
use talos_agent_api::{AgentContinuationRef, AgentMessageStatus, AgentPendingInput};
use talos_error::{ErrorCode, TalosError};
use talos_types::{PendingUserAction, UserActionParams, UserActionState};
use tokio::sync::{oneshot, Mutex};

use crate::binding::Binding;
use crate::connection::{Handle, Incoming, NativeSession};
use crate::interaction::Interaction;
use crate::output::TurnOutput;
use crate::{binding, configuration, input, interaction, ProviderInner};

/// One Talos Session bound to a native ACP Session on the shared connection.
pub struct AcpSession {
    context: AgentSessionContext,
    control: AgentOperationControl,
    connection: Handle,
    provider: Arc<ProviderInner>,
    binding_file: PathBuf,
    live: Mutex<Option<LiveSession>>,
}

struct LiveSession {
    binding: Binding,
    native: NativeSession,
    foreground: Option<Foreground>,
    pending: Option<PendingInteraction>,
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
    submission: Option<Submission>,
    latest_message: Option<String>,
    active: bool,
    echoes: BTreeSet<String>,
    completion: Option<SessionTurnResult>,
}

struct Submission {
    response: Pin<Box<dyn Future<Output = Result<schema::PromptResponse, Error>> + Send>>,
    delivery: Option<SessionTurnInputDelivery>,
}

/// Dropping a cancelled/failed Turn must not leave native foreground work
/// running after Harness force-aborts its task. Waiting keeps that work alive.
struct CancelOnDrop {
    session: ActiveSession<Agent>,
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
    async fn resume_interaction(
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
        foreground.output.rebind(turn).await?;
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
        if let Some(mut foreground) = self.foreground.take() {
            if let Some(submission) = foreground.submission.take() {
                if let Some(delivery) = submission.delivery {
                    delivery.reject(crate::cancelled());
                }
            }
        }
        if let Some(pending) = self.pending.take() {
            pending.interaction.cancel().map_err(crate::sdk_error)?;
        }
        cancelled.map_err(crate::sdk_error)?;
        let cancellation = control.cancellation();
        // Waiting ended the old event pipeline. Harness owns its canonical
        // cancellation settlement; consume native cleanup updates without writing
        // them through that closed sink, until the Agent confirms idle.
        loop {
            tokio::select! {
                incoming = self.native.incoming.recv() => {
                    match incoming.ok_or_else(crate::connection::disconnected)? {
                        Incoming::Update(update) if matches!(*update, schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_))) => return Ok(()),
                        Incoming::Interaction(interaction) => interaction.cancel().map_err(crate::sdk_error)?,
                        Incoming::Update(_) => {}
                    }
                }
                _ = cancellation.requested() => return Err(crate::cancelled()),
            }
        }
    }
}

fn busy() -> TalosError {
    TalosError::new(ErrorCode::Conflict, "Native Session is busy")
}

impl AcpSession {
    pub(crate) fn new(
        context: AgentSessionContext,
        control: AgentOperationControl,
        connection: Handle,
        provider: Arc<ProviderInner>,
    ) -> Self {
        let binding_file = binding::path(&provider.state_root, &provider.provider_id, &context);
        Self {
            context,
            control,
            connection,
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
        if let Some(live) = state.as_ref() {
            if live.foreground.is_some()
                || self
                    .connection
                    .work(&live.binding.session_id)
                    .is_some_and(|work| work.lock().unwrap().has_active())
            {
                return Err(busy());
            }
            let session = live.native.session.clone();
            session
                .close()
                .block_task()
                .await
                .map_err(crate::sdk_error)?;
            self.connection.remove(session.session_id());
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
        let native = match &prior {
            Some(binding) => self.connection.resume(&binding.session_id, &cwd).await?,
            None => self.connection.create(&cwd).await?,
        };
        let binding =
            prior.unwrap_or_else(|| Binding::new(cwd, native.session.session_id().to_string()));
        if let Err(error) = binding.save(&self.binding_file) {
            let _ = native.session.close().block_task().await;
            self.connection.remove(native.session.session_id());
            return Err(error);
        }
        Ok(LiveSession {
            binding,
            native,
            foreground: None,
            pending: None,
        })
    }

    async fn configure(&self, native: &NativeSession, turn: &SessionTurnParams) -> AgentResult<()> {
        let selection = &turn.context.model_selection;
        let values = selection
            .agent_options
            .as_ref()
            .filter(|_| selection.model_ref.provider == self.provider.provider_id)
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Model selection belongs to another Provider",
                )
            })?;
        let options = native.config_options.lock().unwrap().clone();
        let model = configuration::model_request(
            native.session.session_id(),
            &options,
            &turn.context.model_selection,
        )?;
        if let Some(request) = model {
            set_option(native, request).await?;
        }
        for (key, value) in values {
            let request = configuration::option_request(
                native.session.session_id(),
                &native.config_options.lock().unwrap(),
                key,
                value,
            )?;
            if let Some(request) = request {
                set_option(native, request).await?;
            }
        }
        Ok(())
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
            if let Some(result) = foreground.completed() {
                if self
                    .connection
                    .initialize
                    .capabilities
                    .session
                    .as_ref()
                    .is_some_and(|cap| cap.fork.is_some())
                {
                    foreground.boundary.record(
                        &mut live.binding,
                        &self.binding_file,
                        &turn.context.turn_id,
                    )?;
                }
                return Ok(result);
            }
            let accept_input = input_open && foreground.submission.is_none();
            let response = async {
                match foreground.submission.as_mut() {
                    Some(submission) => submission.response.as_mut().await,
                    None => pending().await,
                }
            };
            tokio::select! {
                result = response => {
                    let submission = foreground.submission.take().expect("active submission");
                    match result {
                        Ok(accepted) => {
                            let id = accepted.message_id.to_string();
                            foreground.latest_message = Some(id);
                            if let Some(delivery) = submission.delivery {
                                delivery.accept();
                            }
                        }
                        Err(error) => {
                            let error = crate::sdk_error(error);
                            if let Some(delivery) = submission.delivery {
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
                        let scope = file_scope(turn);
                        match input::prompt(delivery.input(), self.provider.attachment_reader.as_deref(), &scope, &self.connection.prompt_capabilities()).await {
                            Ok(prompt) => {
                                foreground.completion = None;
                                foreground.submission = Some(Submission {
                                    response: Box::pin(live.native.session.send_prompt_blocks(prompt).block_task()),
                                    delivery: Some(delivery),
                                });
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
        match incoming {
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
                match &update {
                    schema::SessionUpdate::StateUpdate(
                        schema::StateUpdate::Running(_) | schema::StateUpdate::RequiresAction(_),
                    ) => {
                        foreground.active = true;
                        foreground.completion = None;
                    }
                    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_)) => {
                        if !foreground.active {
                            return Ok(None);
                        }
                        foreground.active = false;
                    }
                    _ => {}
                }
                if let Some(result) = foreground.output.update(update).await? {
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
                                Some(schema::SessionUpdate::ToolCallUpdate(
                                    subject.tool_call.clone(),
                                )),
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
                        responder.id(),
                        call_id.clone(),
                        UserActionParams::Question(question.clone()),
                        None,
                    ),
                };
                if let Some(update) = update {
                    foreground.boundary.observe(&update);
                    foreground.output.update(update).await?;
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
        let state = self.live.try_lock().map_err(|_| busy())?;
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
                status: crate::account::status(&self.connection).await?,
            });
        }
        if action == Action::NativeHistory {
            let _exclusive = self.detach_for_replay().await?;
            return Ok(Response::NativeHistory {
                messages: crate::native::history(&self.connection, &self.binding_file).await?,
            });
        }
        let binding = Binding::load(&self.binding_file)?.ok_or_else(|| {
            TalosError::new(ErrorCode::ResourceNotFound, "No native Session binding")
        })?;
        let work = self.connection.work(&binding.session_id).ok_or_else(|| {
            TalosError::new(ErrorCode::ResourceExpired, "Native Session is not attached")
        })?;
        if let Action::CancelWork { kind, id } = action {
            crate::work::cancel(
                &work,
                &self.connection.connection,
                &binding.session_id.into(),
                kind,
                &id,
            )
            .await?;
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
        let _exclusive = self.detach_for_replay().await?;
        let target = binding::path(
            &self.provider.state_root,
            &self.provider.provider_id,
            target,
        );
        crate::native::fork(&self.connection, &self.binding_file, &target, at_turn_id).await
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
            if let Err(error) = live.resume_interaction(&turn, cwd, &self.control).await {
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
            live.binding.require_cwd(cwd)?;
            self.configure(&live.native, &turn).await?;
            let mut prompt = input::prompt(
                &turn.initial_input,
                self.provider.attachment_reader.as_deref(),
                &file_scope(&turn),
                &self.connection.prompt_capabilities(),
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
            Foreground {
                output: TurnOutput::new(&turn),
                boundary: Default::default(),
                submission: Some(Submission {
                    response: Box::pin(live.native.session.send_prompt_blocks(prompt).block_task()),
                    delivery: None,
                }),
                latest_message: None,
                active: false,
                echoes: BTreeSet::new(),
                completion: None,
            }
        };
        let mut cancel_guard = CancelOnDrop {
            session: live.native.session.clone(),
            armed: true,
        };
        let result = self.execute(live, &mut foreground, &mut turn).await;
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
        let session = state.as_ref().map(|live| live.native.session.clone());
        if let Some(session) = session {
            let cancellation = control.cancellation();
            tokio::select! {
                result = session.close().block_task() => { result.map_err(crate::sdk_error)?; },
                _ = cancellation.requested() => return Err(crate::cancelled()),
            }
            self.connection.remove(session.session_id());
            state.take();
        }
        Ok(())
    }
}

impl Foreground {
    fn completed(&self) -> Option<SessionTurnResult> {
        if self.submission.is_some() || self.active {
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

async fn set_option(
    native: &NativeSession,
    request: schema::SetSessionConfigOptionRequest,
) -> AgentResult<()> {
    let options = native.config_options.clone();
    let (ready_tx, ready) = oneshot::channel();
    native
        .session
        .connection()
        .send_request_to(Agent, request)
        .on_receiving_result(async move |result| {
            let result = result.map(|response| {
                *options.lock().unwrap() = response.config_options;
            });
            let _ = ready_tx.send(result);
            Ok(())
        })
        .map_err(crate::sdk_error)?;
    ready
        .await
        .map_err(|_| crate::connection::disconnected())?
        .map_err(crate::sdk_error)
}
