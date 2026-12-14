mod compact;
mod turn;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::v2::schema;
use agent_client_protocol::Error;
use talos_agent::{
    AgentFuture, AgentOperationControl, AgentResult, AgentSession, AgentSessionContext,
    SessionCompactionParams, SessionCompactionResult, SessionTurnInputDelivery, SessionTurnParams,
    SessionTurnResult,
};
use talos_agent_api::{AgentContinuationRef, AgentMessageStatus};
use talos_error::{ErrorCode, TalosError};
use tokio::sync::Mutex;

use crate::binding::Binding;
use crate::connection::{Handle, Incoming, NativeSession, Peer, Session};
use crate::interaction::Interaction;
use crate::output::TurnOutput;
use crate::{binding, prompt, ProviderInner};

/// A Talos Session can maintain its local binding without attaching to ACP.
pub struct AcpSession {
    context: AgentSessionContext,
    control: AgentOperationControl,
    provider: Arc<ProviderInner>,
    binding_file: PathBuf,
    terminal_stop_grace: Option<std::time::Duration>,
    supports_compaction: bool,
    v1_concurrent_prompt: bool,
    live: Mutex<Option<LiveSession>>,
    work: crate::connection::SessionWork,
}

struct LiveSession {
    connection: Handle,
    binding: Binding,
    native: NativeSession,
    foreground: Option<Foreground>,
    pending: Option<PendingInteraction>,
    prompt: PromptState,
    v1_in_flight: usize,
    // Keep the V2 acceptance across a forced drop. Rejection may be the only reply.
    response: Option<AgentFuture<'static, Result<schema::PromptResponse, Error>>>,
    context_window: crate::output::ContextWindowState,
    available_commands: Vec<schema::AvailableCommand>,
    delivered_instructions: Option<String>,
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
    context: prompt::ContextRevision,
    output: TurnOutput,
    boundary: crate::native::TurnBoundary,
    delivery: Option<SessionTurnInputDelivery>,
    latest_message: Option<String>,
    awaiting_steer_echo: Option<String>,
    echoes: BTreeSet<String>,
    completion: Option<SessionTurnResult>,
    v1_terminal: Option<AgentResult<schema::IdleStateUpdate>>,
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

fn busy() -> TalosError {
    TalosError::new(ErrorCode::Conflict, "Native Session is busy")
}

impl AcpSession {
    pub(crate) fn new(
        context: AgentSessionContext,
        control: AgentOperationControl,
        provider: Arc<ProviderInner>,
        terminal_stop_grace: Option<std::time::Duration>,
        supports_compaction: bool,
        v1_concurrent_prompt: bool,
    ) -> Self {
        let binding_file = binding::path(&provider.state_root, &provider.provider_id, &context);
        Self {
            context,
            control,
            provider,
            binding_file,
            terminal_stop_grace,
            supports_compaction,
            v1_concurrent_prompt,
            live: Mutex::new(None),
            work: Default::default(),
        }
    }

    async fn handle(&self) -> AgentResult<Handle> {
        self.provider.handle(self.v1_concurrent_prompt).await
    }

    /// Native replay requires an exclusive attachment. Never detach a live
    /// foreground, approval, or Session with background work.
    async fn detach_for_replay(
        &self,
    ) -> AgentResult<tokio::sync::MutexGuard<'_, Option<LiveSession>>> {
        let mut state = self.live.try_lock().map_err(|_| busy())?;
        LiveSession::discard_disconnected(&mut state);
        if let Some(live) = state.as_mut() {
            if live.foreground.is_some() || self.work.lock().unwrap().has_active() {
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

    async fn ensure_native(
        &self,
        turn: &SessionTurnParams,
        prior: Option<Binding>,
    ) -> AgentResult<LiveSession> {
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
        if let Some(binding) = &prior {
            binding.require_cwd(&cwd)?;
        }
        let cancellation = turn.control.cancellation();
        let connection = tokio::select! {
            biased;
            _ = cancellation.requested() => return Err(crate::cancelled()),
            connection = self.handle() => connection?,
        };
        if cwd == self.context.workspace.root {
            talos_fs::create_directory(&cwd, true)?;
        }
        let instructions =
            prompt::session_instructions(&self.context, connection.supports_system_prompt())
                .await?;
        let delivered_instructions = instructions
            .as_deref()
            .map(prompt::instructions_fingerprint);
        let (binding, native) = match prior {
            Some(binding) => {
                let native = connection
                    .resume(&binding.session_id, &cwd, self.work.clone(), instructions)
                    .await?;
                (binding, native)
            }
            None => {
                let native = connection
                    .create(&cwd, self.work.clone(), instructions)
                    .await?;
                let binding = Binding::new(cwd, native.session.session_id().to_string());
                if let Err(error) = binding.save(&self.binding_file) {
                    let _ = native.session.close().await;
                    return Err(error);
                }
                (binding, native)
            }
        };
        Ok(LiveSession::new(
            connection,
            binding,
            native,
            delivered_instructions,
        ))
    }

    // Only a read can restore observation. Never replay a prompt, approval or
    // cancellation on a replacement attachment.
    async fn work_connection(&self, binding: &Binding, restore: bool) -> AgentResult<Handle> {
        if let Some(connection) = self.provider.existing_handle().await {
            if connection.owns_work(&binding.session_id, &self.work) {
                return Ok(connection);
            }
        }
        if !restore {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Native Session is not attached",
            ));
        }
        let mut state = self.live.try_lock().map_err(|_| busy())?;
        LiveSession::discard_disconnected(&mut state);
        if let Some(live) = state.as_ref() {
            if live.binding.session_id != binding.session_id {
                return Err(busy());
            }
            return Ok(live.connection.clone());
        }
        let connection = self.handle().await?;
        connection.v2()?;
        let native = connection
            .resume(
                &binding.session_id,
                &binding.cwd,
                self.work.clone(),
                prompt::session_instructions(&self.context, connection.supports_system_prompt())
                    .await?,
            )
            .await?;
        *state = Some(LiveSession::new(
            connection.clone(),
            binding.clone(),
            native,
            None,
        ));
        Ok(connection)
    }
}

impl LiveSession {
    fn new(
        connection: Handle,
        binding: Binding,
        mut native: NativeSession,
        delivered_instructions: Option<String>,
    ) -> Self {
        let mut context_window = crate::output::ContextWindowState::default();
        if let Some(usage) = native.initial_usage.take() {
            context_window.apply(&usage);
        }
        let available_commands = std::mem::take(&mut native.available_commands);
        let mut session = Self {
            connection,
            binding,
            native,
            foreground: None,
            pending: None,
            prompt: PromptState::Idle,
            v1_in_flight: 0,
            response: None,
            context_window,
            available_commands: Vec::new(),
            delivered_instructions,
        };
        session.set_available_commands(available_commands);
        session
    }

    pub(crate) fn set_available_commands(&mut self, commands: Vec<schema::AvailableCommand>) {
        self.available_commands = commands;
    }

    pub(crate) fn observe_update(&mut self, update: &schema::SessionUpdate) {
        match update {
            schema::SessionUpdate::UsageUpdate(usage) => {
                self.context_window.apply(usage);
            }
            schema::SessionUpdate::AvailableCommandsUpdate(commands) => {
                self.available_commands = commands.available_commands.clone();
            }
            _ => {}
        }
    }
}

impl AgentSession for AcpSession {
    fn has_live_continuation(&self, continuation: &AgentContinuationRef) -> AgentResult<bool> {
        let mut state = self.live.try_lock().map_err(|_| busy())?;
        LiveSession::discard_disconnected(&mut state);
        let Some(live) = state.as_mut() else {
            return Ok(false);
        };
        let Some(pending) = live
            .pending
            .as_ref()
            .filter(|p| p.action_id == continuation.opaque_id)
        else {
            return Ok(false);
        };
        if pending.interaction.cancelled() {
            // No reply will be admitted. The next Turn still requires native idle.
            live.request_cancel()?;
            return Ok(false);
        }
        Ok(true)
    }

    async fn activity(
        &self,
        action: talos_types::SessionActivityAction,
    ) -> AgentResult<talos_types::SessionActivityResponse> {
        use talos_types::{SessionActivityAction as Action, SessionActivityResponse as Response};
        if action == Action::AccountStatus {
            return Ok(Response::AccountStatus {
                status: crate::account::status(&self.handle().await?).await?,
            });
        }
        if action == Action::NativeHistory {
            let connection = self.handle().await?;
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
        let connection = self
            .work_connection(&binding, action == Action::BackgroundWork)
            .await?;
        let v2 = connection.v2()?;
        let work = &self.work;
        if let Action::CancelWork { kind, id } = action {
            crate::work::cancel(work, v2, &binding.session_id.into(), kind, &id).await?;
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
        let connection = self.handle().await?;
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
        let mut state = self.live.lock().await;
        LiveSession::discard_disconnected(&mut state);
        // Another Worker sharing this home may have cleared or advanced the
        // binding while we did not own the Session.
        let mut binding = Binding::load(&self.binding_file)?;
        if let Some(live) = state.as_mut() {
            if let Some(current) = binding.take_if(|b| b.session_id == live.binding.session_id) {
                live.binding = current;
            } else {
                let _ = live.native.session.close().await;
                state.take();
            }
        }
        if state.is_none() {
            if turn.continuation.is_some() {
                return Err(TalosError::new(
                    ErrorCode::ResourceExpired,
                    "ACP interaction continuation is no longer live",
                ));
            }
            *state = Some(self.ensure_native(&turn, binding).await?);
        }
        let cwd = turn
            .context
            .working_directory
            .as_deref()
            .unwrap_or(&self.context.workspace.root);
        let mut foreground = if let Some(continuation) = &turn.continuation {
            let live = state.as_mut().expect("native Session");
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
            {
                let live = state.as_mut().expect("native Session");
                if live.foreground.is_some() || live.pending.is_some() {
                    return Err(TalosError::new(
                        ErrorCode::ActiveTurnRunning,
                        "ACP Session is waiting for its pending Turn input",
                    ));
                }
                live.require_idle_prompt()?;
                live.binding.require_cwd(cwd)?;
                if live.connection.supports_system_prompt()
                    && !self.work.lock().unwrap().has_active()
                {
                    let changed = if live.binding.context.is_empty() {
                        prompt::session_instructions(&self.context, true)
                            .await?
                            .as_deref()
                            .map(prompt::instructions_fingerprint)
                            != live.delivered_instructions
                    } else {
                        prompt::instructions_changed(&self.context, &live.binding.context).await?
                    };
                    if changed {
                        let binding_snapshot = live.binding.clone();
                        let prev_context_window = live.context_window.clone();
                        live.native
                            .session
                            .close()
                            .await
                            .map_err(crate::sdk_error)?;
                        state.take();
                        let mut refreshed =
                            self.ensure_native(&turn, Some(binding_snapshot)).await?;
                        if refreshed.context_window.is_empty() {
                            refreshed.context_window = prev_context_window;
                        }
                        *state = Some(refreshed);
                    }
                }
            }
            let live = state.as_mut().expect("native Session");
            self.provider
                .permissions
                .apply(
                    &live.native,
                    &turn.context,
                    &self.provider,
                    &mut live.binding,
                    &self.binding_file,
                )
                .await?;
            let (blocks, context) = prompt::build_turn(
                &turn,
                &self.provider.attachment_reader,
                self.provider.memory_reader.as_ref(),
                &live.binding.context,
                live.connection.supports_system_prompt(),
                &live.connection.prompt_capabilities(),
            )
            .await?;
            // Session setup and configuration responses use SDK ordered callbacks.
            // All preceding replay/state updates are already queued here; discard
            // that prefix before publishing this Turn's prompt, not after its echo.
            while let Ok(incoming) = live.native.incoming.try_recv() {
                match incoming {
                    Incoming::Update(update) => live.observe_update(&update),
                    Incoming::Interaction(interaction) => {
                        interaction.cancel().map_err(crate::sdk_error)?;
                        return Err(TalosError::new(
                            ErrorCode::ResourceExpired,
                            "ACP resumed an interaction without a live Talos continuation",
                        ));
                    }
                    Incoming::V1End(_) | Incoming::Overflow => {}
                }
            }
            if turn.control.cancellation().is_requested()
                || self.control.cancellation().is_requested()
            {
                return Err(crate::cancelled());
            }
            live.connection
                .observe_title(&live.binding.session_id, &blocks);
            live.submit(blocks)?;
            Foreground {
                context,
                output: TurnOutput::with_context_window(
                    turn.events.clone(),
                    live.context_window.clone(),
                ),
                boundary: Default::default(),
                delivery: None,
                latest_message: None,
                awaiting_steer_echo: None,
                echoes: BTreeSet::new(),
                completion: None,
                v1_terminal: None,
            }
        };
        let live = state.as_mut().expect("native Session");
        let mut cancel_guard = CancelOnDrop {
            session: live.native.session.clone(),
            armed: true,
        };
        let result = self.execute(live, &mut foreground, &mut turn).await;
        live.context_window = foreground.output.context_window();
        if let Some(commands) = foreground.output.take_available_commands() {
            live.set_available_commands(commands);
        }
        cancel_guard.armed = live.prompt != PromptState::Idle;
        match &result {
            Ok(SessionTurnResult::WaitingForInput { .. }) => {
                foreground.output.suspend();
                live.foreground = Some(foreground);
                cancel_guard.armed = false;
            }
            Ok(SessionTurnResult::Completed { .. }) => {
                if turn.context.project_id.is_none()
                    && live.binding.cwd == self.context.workspace.root
                {
                    foreground
                        .output
                        .import_workspace_files(&self.provider, &self.context)
                        .await?;
                }
                foreground
                    .output
                    .finish(AgentMessageStatus::Completed)
                    .await?;
                let mut changed = live.binding.context != foreground.context;
                live.binding.context = foreground.context;
                if live.connection.can_fork() {
                    changed |= foreground
                        .boundary
                        .record(&mut live.binding, &turn.context.turn_id);
                }
                if changed {
                    live.binding.save(&self.binding_file)?;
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
        params: SessionCompactionParams,
    ) -> AgentResult<SessionCompactionResult> {
        self.compact_session(params).await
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
            // Without a native close barrier, the V1 prompt result still targets
            // this Session ID. Keep its route until that result has been drained.
            if matches!(&live.connection.peer, Peer::V1(peer) if !peer.can_close()) {
                live.require_idle_prompt()?;
            }
            let cancellation = control.cancellation();
            tokio::select! {
                result = async {
                    let session = &live.native.session;
                    if let (Some(grace), Peer::V2(peer, _)) = (self.terminal_stop_grace, &live.connection.peer) {
                        crate::work::stop_terminals(&self.work, peer, session.session_id(), grace).await;
                    }
                    session.close().await
                } => { result.map_err(crate::sdk_error)?; },
                _ = cancellation.requested() => return Err(crate::cancelled()),
            }
            state.take();
        }
        Ok(())
    }
}
