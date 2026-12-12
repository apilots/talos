use std::collections::BTreeSet;
use std::future::{pending, Future};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use agent_client_protocol::v2::{schema, ActiveSession, Responder};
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
    permission: Option<Permission>,
}

struct Permission {
    action_id: String,
    request: schema::RequestPermissionRequest,
    responder: Responder<schema::RequestPermissionResponse>,
}

/// SDK submission identity and the last observed foreground activity.
/// Acceptance, user echoes and completion can arrive in either order.
struct Foreground {
    output: TurnOutput,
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
        let binding = prior.unwrap_or_else(|| Binding {
            cwd,
            session_id: native.session.session_id().to_string(),
        });
        if let Err(error) = binding.save(&self.binding_file) {
            let _ = native.session.close().block_task().await;
            self.connection.remove(native.session.session_id());
            return Err(error);
        }
        Ok(LiveSession {
            binding,
            native,
            foreground: None,
            permission: None,
        })
    }

    async fn configure(&self, native: &NativeSession, turn: &SessionTurnParams) -> AgentResult<()> {
        let options = native.config_options.lock().unwrap().clone();
        let model = configuration::model_request(
            native.session.session_id(),
            &options,
            &turn.context.model_selection,
        )?;
        if let Some(request) = model {
            set_option(native, request).await?;
        }
        let options = native.config_options.lock().unwrap().clone();
        let reasoning = configuration::reasoning_request(
            native.session.session_id(),
            &options,
            &turn.context.model_selection,
        )?;
        if let Some(request) = reasoning {
            set_option(native, request).await?;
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
                        match input::prompt(delivery.input(), self.provider.attachment_reader.as_deref(), &scope, &self.prompt_capabilities()).await {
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
            Incoming::Permission { request, responder } => {
                if responder.cancellation().is_cancelled() {
                    responder
                        .respond(interaction::response_outcome(
                            talos_types::ExternalPermissionResponse::Cancelled,
                        ))
                        .map_err(crate::sdk_error)?;
                    return Ok(None);
                }
                if let Some(schema::RequestPermissionSubject::ToolCall(subject)) = &request.subject
                {
                    foreground
                        .output
                        .update(schema::SessionUpdate::ToolCallUpdate(
                            subject.tool_call.clone(),
                        ))
                        .await?;
                }
                let action_id = format!("acp:{}:{}", turn.context.turn_id, responder.id());
                let params = interaction::request_params(&request);
                let call_id = match params.subject.as_deref() {
                    Some(talos_types::ExternalPermissionSubject::ToolCall { call_id, .. }) => {
                        call_id.clone()
                    }
                    _ => action_id.clone(),
                };
                live.permission = Some(Permission {
                    action_id: action_id.clone(),
                    request,
                    responder,
                });
                return Ok(Some(SessionTurnResult::WaitingForInput {
                    pending: Box::new(AgentPendingInput::UserAction {
                        action: PendingUserAction {
                            action_id: action_id.clone(),
                            call_id,
                            item_id: None,
                            state: UserActionState::Pending,
                            params: UserActionParams::ExternalPermission(params),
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

    fn prompt_capabilities(&self) -> schema::PromptCapabilities {
        self.connection
            .initialize
            .capabilities
            .session
            .as_ref()
            .and_then(|session| session.prompt.clone())
            .unwrap_or_default()
    }
}

impl AgentSession for AcpSession {
    async fn turn(&self, mut turn: SessionTurnParams) -> AgentResult<SessionTurnResult> {
        if turn.context.session != self.context {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "ACP Turn targets another bound Session",
            ));
        }
        if turn.control.cancellation().is_requested() || self.control.cancellation().is_requested()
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
            *state = Some(self.ensure_native(&turn).await?);
        }
        let live = state.as_mut().expect("native Session");
        let cwd = turn
            .context
            .working_directory
            .as_deref()
            .unwrap_or(&self.context.workspace.root);
        live.binding.require_cwd(cwd)?;
        let mut foreground = if let Some(continuation) = &turn.continuation {
            let permission = live.permission.as_ref().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceExpired,
                    "ACP permission continuation is no longer live",
                )
            })?;
            if continuation.opaque_id != permission.action_id {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "ACP continuation targets another pending action",
                ));
            }
            if permission.responder.cancellation().is_cancelled() {
                return Err(TalosError::new(
                    ErrorCode::ResourceExpired,
                    "ACP Agent cancelled the pending permission",
                ));
            }
            let response = interaction::permission_response(
                &permission.request,
                &permission.action_id,
                &turn.initial_input,
            )?;
            let mut foreground = live.foreground.take().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceExpired,
                    "ACP foreground continuation is no longer live",
                )
            })?;
            if let Err(error) = foreground.output.rebind(&turn).await {
                live.foreground = Some(foreground);
                return Err(error);
            }
            let permission = live.permission.take().expect("validated permission");
            permission
                .responder
                .respond(response)
                .map_err(crate::sdk_error)?;
            foreground
        } else {
            if live.foreground.is_some() || live.permission.is_some() {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "ACP Session is waiting for its pending Turn input",
                ));
            }
            self.configure(&live.native, &turn).await?;
            let mut prompt = input::prompt(
                &turn.initial_input,
                self.provider.attachment_reader.as_deref(),
                &file_scope(&turn),
                &self.prompt_capabilities(),
            )
            .await?;
            prompt.insert(0, workspace_context.expect("new Turn Workspace context"));
            // Session setup and configuration responses use SDK ordered callbacks.
            // All preceding replay/state updates are already queued here; discard
            // that prefix before publishing this Turn's prompt, not after its echo.
            while let Ok(incoming) = live.native.incoming.try_recv() {
                if let Incoming::Permission { responder, .. } = incoming {
                    responder
                        .respond(interaction::response_outcome(
                            talos_types::ExternalPermissionResponse::Cancelled,
                        ))
                        .map_err(crate::sdk_error)?;
                    return Err(TalosError::new(
                        ErrorCode::ResourceExpired,
                        "ACP resumed a permission without a live Talos continuation",
                    ));
                }
            }
            Foreground {
                output: TurnOutput::new(&turn),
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
        let permission = live.permission.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceExpired,
                "ACP permission continuation is no longer live",
            )
        })?;
        if permission.action_id != continuation.opaque_id {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "ACP cancellation targets another pending action",
            ));
        }
        // Cancel only this native Session's foreground work. The exact permission
        // belongs to that work; closing the Session would also discard resources
        // that must remain usable by the next Turn.
        live.native
            .session
            .cancel_active_work()
            .map_err(crate::sdk_error)?;
        let permission = live.permission.take().expect("validated permission");
        if let Some(mut foreground) = live.foreground.take() {
            if let Some(submission) = foreground.submission.take() {
                if let Some(delivery) = submission.delivery {
                    delivery.reject(crate::cancelled());
                }
            }
        }
        permission
            .responder
            .respond(interaction::response_outcome(
                talos_types::ExternalPermissionResponse::Cancelled,
            ))
            .map_err(crate::sdk_error)?;
        // Waiting ended the old event pipeline. Harness owns its canonical
        // cancellation settlement; consume native cleanup updates without writing
        // them through that closed sink, until the Agent confirms idle.
        loop {
            tokio::select! {
                incoming = live.native.incoming.recv() => {
                    match incoming.ok_or_else(crate::connection::disconnected)? {
                        Incoming::Update(schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_))) => return Ok(()),
                        Incoming::Permission { responder, .. } => {
                            responder.respond(interaction::response_outcome(
                                talos_types::ExternalPermissionResponse::Cancelled,
                            )).map_err(crate::sdk_error)?;
                        }
                        Incoming::Update(_) => {}
                    }
                }
                _ = cancellation.requested() => return Err(crate::cancelled()),
            }
        }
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
