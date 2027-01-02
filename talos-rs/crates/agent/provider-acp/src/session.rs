mod compact;
mod live;
mod process;
mod relocation;
mod turn;

use std::sync::Arc;

use agent_client_protocol::v2::schema;
use talos_agent::{
    AgentOperationControl, AgentResult, AgentSession, AgentSessionContext, SessionCompactionParams,
    SessionCompactionResult, SessionTurnInputDelivery, SessionTurnParams, SessionTurnResult,
};
use talos_agent_api::{AgentContinuationRef, AgentMessageStatus};
use talos_error::{ErrorCode, TalosError};
use tokio::sync::Mutex;

use crate::binding::{AcpBindingKey, Binding, SessionPolicy};
use crate::connection::{prompt::Prompt, Handle, NativeSession, Session};
use crate::interaction::Interaction;
use crate::output::TurnOutput;
use crate::{prompt, ProviderInner};

/// A Talos Session can maintain its local binding without attaching to ACP.
pub struct AcpSession {
    context: AgentSessionContext,
    control: AgentOperationControl,
    provider: Arc<ProviderInner>,
    inspector: Arc<dyn crate::AcpProviderInspector>,
    binding_key: AcpBindingKey,
    terminal_stop_grace: Option<std::time::Duration>,
    concurrent_prompts: bool,
    cache_policy: Option<crate::CachePolicy>,
    pub(crate) inspection: tokio::sync::RwLock<()>,
    connection: Mutex<Option<crate::connection::Connection>>,
    live: Mutex<Option<LiveSession>>,
    work: std::sync::RwLock<crate::connection::SessionWork>,
}

struct LiveSession {
    connection: Handle,
    binding: Binding,
    native: NativeSession,
    idle_close: Option<tokio::sync::oneshot::Receiver<AgentResult<()>>>,
    foreground: Option<Foreground>,
    pending: Option<PendingInteraction>,
    prompt: Prompt,
    context_window: crate::output::ContextWindowState,
    available_commands: Vec<schema::AvailableCommand>,
    delivered_instructions: Option<String>,
}

struct PendingInteraction {
    action_id: String,
    interaction: Interaction,
}

struct Foreground {
    context: prompt::ContextRevision,
    output: TurnOutput,
    boundary: crate::native::TurnBoundary,
    delivery: Option<SessionTurnInputDelivery>,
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

fn invalid_action_mismatch(msg: &'static str) -> TalosError {
    TalosError::new(ErrorCode::Conflict, msg)
}

fn expired_continuation() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceExpired,
        "ACP interaction continuation is no longer live",
    )
}

impl AcpSession {
    fn is_cancelled(&self, turn: &AgentOperationControl) -> bool {
        turn.cancellation().is_requested() || self.control.cancellation().is_requested()
    }

    pub(crate) fn new(
        context: AgentSessionContext,
        control: AgentOperationControl,
        provider: Arc<ProviderInner>,
        inspector: Arc<dyn crate::AcpProviderInspector>,
        terminal_stop_grace: Option<std::time::Duration>,
        concurrent_prompts: bool,
        cache_policy: Option<crate::CachePolicy>,
    ) -> Self {
        let binding_key = AcpBindingKey::from_context(&provider.provider_id, &context);
        Self {
            context,
            control,
            provider,
            inspector,
            binding_key,
            terminal_stop_grace,
            concurrent_prompts,
            cache_policy,
            inspection: Default::default(),
            connection: Mutex::new(None),
            live: Mutex::new(None),
            work: std::sync::RwLock::new(Default::default()),
        }
    }

    fn is_primary(&self) -> bool {
        crate::is_primary_session(&self.context)
    }

    fn check_binding_policy(&self, binding: &Binding) -> AgentResult<()> {
        binding.require_policy(
            self.is_primary(),
            self.provider.has_isolated_primary_process(),
            self.provider.primary_preferred_modes,
        )?;
        Ok(())
    }

    async fn validate_resumed_mode(
        &self,
        binding: &Binding,
        native: &NativeSession,
    ) -> AgentResult<()> {
        if self.is_primary()
            && binding.primary_mode().is_none()
            && crate::permissions::select_primary_mode(
                native,
                self.provider.primary_preferred_modes,
            )
            .is_some()
        {
            let _ = native.session.close().await;
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Primary ACP Session binding is missing the required restrictive mode policy",
            ));
        }
        Ok(())
    }

    /// Native replay requires an exclusive attachment. Never detach a live
    /// foreground, approval, or Session with background work.
    async fn detach_for_replay(
        &self,
    ) -> AgentResult<tokio::sync::MutexGuard<'_, Option<LiveSession>>> {
        let mut state = self.live.try_lock().map_err(|_| busy())?;
        LiveSession::discard_disconnected(&mut state);
        if self.work().lock().unwrap().has_active() {
            return Err(busy());
        }
        if let Some(live) = state.as_mut() {
            if live.foreground.is_some() || live.pending.is_some() {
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
            self.check_binding_policy(binding)?;
        }
        let cancellation = turn.control.cancellation();
        if self.context.session_kind == talos_types::SessionKind::Standard
            && self.context.bound_agent_id.is_none()
            && prior.is_none()
            && cwd == self.context.workspace.root
            && self.prewarm_enabled()
            && self.connection.lock().await.is_none()
        {
            let key = crate::prewarm::PrewarmKey::for_workspace(&self.context.workspace);
            let session_cancel = self.control.cancellation();
            if let Some(prepared) = crate::prewarm::PrewarmPool::take_for_adoption(
                &self.provider,
                &key,
                &cancellation,
                &session_cancel,
            )
            .await?
            {
                let valid_handle = (!prepared.native.disconnected())
                    .then(|| prepared.connection.handle())
                    .flatten();
                let instructions_match = match &valid_handle {
                    Some(handle) if prepared.cwd == cwd => {
                        let expected = prompt::workspace_instructions(
                            &self.context.workspace,
                            handle.supports_system_prompt(),
                        )
                        .await?
                        .as_deref()
                        .map(prompt::instructions_fingerprint);
                        prepared.delivered_instructions == expected
                    }
                    _ => false,
                };
                if let (Some(handle), true) =
                    (valid_handle, instructions_match && self.prewarm_enabled())
                {
                    let crate::prewarm::PreparedSession {
                        mut connection,
                        native,
                        work,
                        cwd: prepared_cwd,
                        delivered_instructions,
                    } = prepared;
                    let binding =
                        Binding::new(prepared_cwd, native.session.session_id().to_string());
                    if let Err(error) = binding
                        .save(self.provider.bindings.as_ref(), &self.binding_key)
                        .await
                    {
                        let _ = native.session.close().await;
                        let permit = self.provider.probe_drains.clone().try_acquire_owned().ok();
                        let _ = connection.detach_shutdown(permit).await;
                        return Err(error);
                    }
                    connection.bind_session_cancellation(self.control.cancellation());
                    *self.work.write().unwrap() = work;
                    *self.connection.lock().await = Some(connection);
                    return Ok(LiveSession::new(
                        handle,
                        binding,
                        native,
                        delivered_instructions,
                    ));
                }
                crate::prewarm::discard_prepared_detached(prepared, &self.provider.probe_drains)
                    .await;
            }
        }
        let connection = tokio::select! {
            biased;
            _ = cancellation.requested() => return Err(crate::cancelled()),
            connection = self.handle() => connection?,
        };
        if cwd == self.context.workspace.root {
            talos_fs::create_directory(&cwd, true)?;
        }
        if let Some(binding) = prior.as_ref().filter(|b| !b.fresh) {
            return self.resume_native(connection, binding).await;
        }
        let instructions =
            prompt::session_instructions(&self.context, connection.supports_system_prompt())
                .await?;
        let delivered_instructions = instructions
            .as_deref()
            .map(prompt::instructions_fingerprint);
        let native = connection.create(&cwd, self.work(), instructions).await?;
        let mut binding = Binding::new(cwd, native.session.session_id().to_string());
        if let Some(reset) = prior {
            binding.segments = reset.segments;
            binding.revision = reset.revision;
        }
        if self.is_primary() {
            let selected_mode = crate::permissions::select_primary_mode(
                &native,
                self.provider.primary_preferred_modes,
            );
            binding = binding.with_policy(Some(SessionPolicy::Primary {
                mode: selected_mode,
                isolated_process: self.provider.has_isolated_primary_process(),
            }));
        }
        if let Err(error) = binding
            .save(self.provider.bindings.as_ref(), &self.binding_key)
            .await
        {
            let _ = native.session.close().await;
            return Err(error);
        }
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
        self.check_binding_policy(binding)?;
        if binding.fresh || binding.moving_to.is_some() {
            return Err(busy());
        }
        // Consume a late successful close before considering the route. An
        // active foreground still owns the lock and permits concurrent reads.
        if let Ok(mut state) = self.live.try_lock() {
            LiveSession::discard_disconnected(&mut state);
        }
        if let Some(connection) = self.existing_handle().await {
            if connection.owns_work(&binding.session_id, &self.work()) {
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
        connection.require_background_work()?;
        *state = Some(self.resume_native(connection.clone(), binding).await?);
        Ok(connection)
    }

    async fn resume_native(
        &self,
        connection: Handle,
        binding: &Binding,
    ) -> AgentResult<LiveSession> {
        let instructions =
            prompt::session_instructions(&self.context, connection.supports_system_prompt())
                .await?;
        let delivered_instructions = instructions
            .as_deref()
            .map(prompt::instructions_fingerprint);
        let native = connection
            .resume(
                &binding.session_id,
                &binding.cwd,
                // Preserve the work registry inherited from an adopted prewarmed session.
                self.work(),
                instructions,
            )
            .await
            .map_err(|error| {
                crate::output::resume_error(self.context.provider_kind, &binding.session_id, error)
            })?;
        self.validate_resumed_mode(binding, &native).await?;
        Ok(LiveSession::new(
            connection,
            binding.clone(),
            native,
            delivered_instructions,
        ))
    }
}

impl AgentSession for AcpSession {
    fn idle_since(&self) -> Option<tokio::time::Instant> {
        self.process_idle_since()
    }

    async fn release_idle(&self, since: tokio::time::Instant) -> AgentResult<()> {
        self.release_idle_process(since).await
    }

    async fn native_session_title(&self) -> AgentResult<Option<String>> {
        let _inspection = self.inspection.read().await;
        let Some(connection) = self.existing_handle().await else {
            return Ok(None);
        };
        let Some(binding) =
            Binding::load(self.provider.bindings.as_ref(), &self.binding_key).await?
        else {
            return Ok(None);
        };
        Ok(connection.title(&binding.session_id).await)
    }

    async fn supports_dynamic_input(&self) -> bool {
        self.existing_handle()
            .await
            .is_some_and(|handle| handle.capabilities().dynamic_input)
    }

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
    ) -> AgentResult<Option<talos_types::SessionActivityResponse>> {
        use talos_types::{SessionActivityAction as Action, SessionActivityResponse as Response};
        let _inspection = self.inspection.read().await;
        if action == Action::AccountStatus {
            let handle = self.handle().await?;
            talos_fs::create_directory(&self.context.workspace.root, true)?;
            let ctx = crate::AcpInspectContext::new(
                &self.provider,
                &self.context.workspace.root,
                &[],
                false,
                Some(&handle),
                self.inspector.as_ref(),
            );
            let status = self.inspector.account_status(&ctx).await?.ok_or_else(|| {
                talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "This ACP Agent does not support account status",
                )
            })?;
            return Ok(Some(Response::AccountStatus { status }));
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
            return Ok(Some(Response::NativeHistory {
                messages: crate::native::history(
                    &connection,
                    self.provider.bindings.as_ref(),
                    &self.binding_key,
                )
                .await?,
            }));
        }
        let binding = Binding::load(self.provider.bindings.as_ref(), &self.binding_key)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::ResourceNotFound, "No native Session binding")
            })?;
        let connection = self
            .work_connection(&binding, action == Action::BackgroundWork)
            .await?;
        let work = self.work();
        let work = &work;
        if let Action::CancelWork { kind, id } = action {
            connection
                .cancel_work(work, &binding.session_id, kind, &id)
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
            return Ok(Some(Response::CancelWork { item }));
        }
        connection.require_background_work()?;
        let items = work.lock().unwrap().items()?;
        Ok(Some(Response::BackgroundWork { items }))
    }

    async fn relocate(
        &self,
        placement: agent_protocol::acp_binding::NativePlacement,
    ) -> AgentResult<Option<agent_protocol::acp_binding::NativeMove>> {
        self.relocate_checkout(placement).await
    }

    async fn fork(&self, target: &AgentSessionContext, at_turn_id: &str) -> AgentResult<bool> {
        let _inspection = self.inspection.read().await;
        let connection = self.handle().await?;
        if !connection.can_fork() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP Agent does not support session/fork",
            ));
        }
        let _exclusive = self.detach_for_replay().await?;
        let target = AcpBindingKey::from_context(&self.provider.provider_id, target);
        crate::native::fork(
            &connection,
            self.provider.bindings.as_ref(),
            &self.binding_key,
            &target,
            at_turn_id,
        )
        .await?;
        Ok(true)
    }

    async fn turn(&self, mut turn: SessionTurnParams) -> AgentResult<SessionTurnResult> {
        if turn.context.session != self.context {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "ACP Turn targets another bound Session",
            ));
        }
        if turn.continuation.is_none() && self.is_cancelled(&turn.control) {
            return Err(crate::cancelled());
        }
        let mut state = self.live.lock().await;
        LiveSession::discard_disconnected(&mut state);
        // Another process sharing this home may have cleared or advanced the
        // binding while we did not own the Session.
        let mut binding = Binding::load(self.provider.bindings.as_ref(), &self.binding_key).await?;
        if let Some(live) = state.as_mut() {
            if let Some(current) = binding.take_if(|b| b.matches_attachment(&live.binding)) {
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
            *state = Some(
                self.ensure_native(&turn, binding)
                    .await
                    .map_err(crate::output::turn_setup_error)?,
            );
        }
        let cwd = turn
            .context
            .working_directory
            .as_deref()
            .unwrap_or(&self.context.workspace.root);
        let mut foreground = if let Some(continuation) = &turn.continuation {
            let live = state.as_mut().expect("native Session");
            live.require_pending(
                &continuation.opaque_id,
                "ACP continuation targets another pending action",
            )?;
            if let Err(error) = live.resume_interaction(&turn, cwd, &self.control) {
                let error = match live.foreground.as_ref() {
                    Some(foreground) => foreground.output.turn_error(error),
                    None => crate::output::turn_setup_error(error),
                };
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
                live.require_idle_prompt()
                    .map_err(crate::output::turn_setup_error)?;
                live.binding.require_cwd(cwd)?;
                if live.connection.supports_system_prompt()
                    && !self.work().lock().unwrap().has_active()
                {
                    let current_instructions = prompt::session_instructions(&self.context, true)
                        .await?
                        .as_deref()
                        .map(prompt::instructions_fingerprint);
                    let changed = current_instructions != live.delivered_instructions;
                    if changed {
                        let binding_snapshot = live.binding.clone();
                        let prev_context_window = live.context_window.clone();
                        live.native
                            .session
                            .close()
                            .await
                            .map_err(|e| crate::output::turn_setup_error(crate::sdk_error(e)))?;
                        state.take();
                        let mut refreshed = self
                            .ensure_native(&turn, Some(binding_snapshot))
                            .await
                            .map_err(crate::output::turn_setup_error)?;
                        if refreshed.context_window.is_empty() {
                            refreshed.context_window = prev_context_window;
                        }
                        *state = Some(refreshed);
                    }
                }
            }
            let live = state.as_mut().expect("native Session");
            if self.is_primary() {
                crate::permissions::apply_primary(
                    &live.native,
                    &turn.context,
                    &self.provider,
                    live.binding.primary_mode(),
                )
                .await
                .map_err(crate::output::turn_setup_error)?;
            } else {
                self.provider
                    .permissions
                    .apply(
                        &live.native,
                        &turn.context,
                        &self.provider,
                        &mut live.binding,
                        self.provider.bindings.as_ref(),
                        &self.binding_key,
                    )
                    .await
                    .map_err(crate::output::turn_setup_error)?;
            }
            let (blocks, context) = prompt::build_turn(
                &turn,
                &self.provider,
                &live.binding.context,
                live.delivered_instructions.as_deref(),
                &live.connection.prompt_capabilities(),
            )
            .await?;
            // Session setup and configuration responses use SDK ordered callbacks.
            // All preceding replay/state updates are already queued here; discard
            // that prefix before publishing this Turn's prompt, not after its echo.
            live.drain_idle_incoming()
                .map_err(crate::output::turn_setup_error)?;
            if self.is_cancelled(&turn.control) {
                return Err(crate::cancelled());
            }
            live.connection
                .observe_title(&live.binding.session_id, &blocks);
            live.submit(blocks)
                .map_err(crate::output::turn_setup_error)?;
            Foreground {
                context,
                output: TurnOutput::with_context_window(
                    turn.events.clone(),
                    live.context_window.clone(),
                ),
                boundary: Default::default(),
                delivery: None,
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
        cancel_guard.armed = !live.prompt.is_idle();
        match &result {
            Ok(SessionTurnResult::WaitingForInput { .. }) => {
                foreground.output.suspend();
                live.foreground = Some(foreground);
                cancel_guard.armed = false;
            }
            Ok(SessionTurnResult::Completed { .. }) => {
                if !self.is_primary()
                    && !self.provider.session_artifacts
                    && turn.context.project_id.is_none()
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
                    live.binding
                        .save(self.provider.bindings.as_ref(), &self.binding_key)
                        .await?;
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
        let _inspection = self.inspection.read().await;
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
        live.require_pending(
            &continuation.opaque_id,
            "ACP cancellation targets another pending action",
        )?;
        live.cancel_foreground(&control).await
    }

    async fn clear(&self, control: AgentOperationControl) -> AgentResult<()> {
        self.close(control).await?;
        Binding::delete(self.provider.bindings.as_ref(), &self.binding_key).await
    }

    async fn close(&self, control: AgentOperationControl) -> AgentResult<()> {
        let _exclusive = self.inspection.write().await;
        let mut state = self.live.lock().await;
        LiveSession::discard_disconnected(&mut state);
        if let Some(live) = state.as_mut() {
            // Without a close barrier, late prompt results still target this route.
            if !live.connection.can_close_session() {
                live.require_idle_prompt()?;
            }
            let cancellation = control.cancellation();
            let work = self.work();
            let close_result = tokio::select! {
                biased;
                _ = cancellation.requested() => Err(crate::cancelled()),
                result = live.native.session.close_with_work(&work, self.terminal_stop_grace) => {
                    result.map_err(crate::sdk_error)
                }
            };
            state.take();
            if let Err(error) = close_result {
                // Always drop/reap the transport on abrupt cancelled close.
                if let Some(connection) = self.connection.lock().await.take() {
                    drop(connection);
                }
                return Err(error);
            }
        }
        let mut slot = self.connection.lock().await;
        if let Some(connection) = slot.take() {
            // Always reap the driver, but do not replay a prior transport failure.
            let connected = connection.handle().is_some();
            let result = connection.shutdown().await;
            if connected {
                result?;
            }
        }
        Ok(())
    }
}
