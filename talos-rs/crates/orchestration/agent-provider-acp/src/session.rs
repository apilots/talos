use std::path::PathBuf;
use std::sync::Arc;

use talos_agent::{AgentContext, AgentResult};
use talos_agent_api::{AgentNativeSessionCommand, AgentNativeSessionResult};
use talos_error::{ErrorCode, TalosError};

use crate::binding::{Binding, SessionId};
use crate::protocol::{Peer, PeerMode, PeerSetup};
use crate::{AcpLaunch, AcpSession, AcpTrustedContext, AcpTrustedContextParams, LiveSession};

impl<P: AcpLaunch> AcpSession<P> {
    pub(crate) async fn ensure_peer(
        &self,
        context: AcpTrustedContextParams,
        initial: Option<AgentContext>,
        history_cursor: Option<&talos_types::SessionHistoryCursor>,
        mode: PeerMode,
    ) -> AgentResult<Arc<Peer>> {
        let cwd = self.working_directory(&context)?;
        let mut live = self.live.lock().await;
        if live
            .as_ref()
            .is_some_and(|session| session.peer.is_terminated())
        {
            live.take();
        }
        if let Some(session) = live.as_ref() {
            crate::binding::require_same_cwd(&session.cwd, &cwd)?;
            if !session.peer.management_only || matches!(mode, PeerMode::Management) {
                return Ok(session.peer.clone());
            }
        }
        if let Some(session) = live.take() {
            let peer = Arc::try_unwrap(session.peer).map_err(|_| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "External Agent management is still in use",
                )
            })?;
            peer.disconnect().await?;
        }
        if context.working_directory.is_none() {
            talos_fs::create_directory(&cwd, /*recursive*/ true)?;
        }
        let stored = Binding::load(&self.binding_file)?;
        if let Some(binding) = &stored {
            crate::binding::require_same_cwd(&binding.cwd, &cwd)?;
        } else if matches!(mode, PeerMode::Execution)
            && history_cursor.is_some_and(|cursor| cursor.completed_turn_id.is_some())
        {
            return Err(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "The external Agent session binding is missing",
            ));
        }
        let setup = self
            .peer_setup(
                context,
                initial,
                stored.as_ref().map(|binding| binding.session.clone()),
            )
            .await?;
        let mut setup = setup;
        setup.management_only = matches!(mode, PeerMode::Management);
        setup.selection_state = stored
            .as_ref()
            .map(|binding| binding.selection_state.clone())
            .unwrap_or_default();
        let peer = self.spawn_peer(setup).await?;
        if stored.is_none() && matches!(mode, PeerMode::Execution) {
            if let Err(error) = self.save_peer_binding(&cwd, &peer) {
                if let Err(cleanup) = peer.close().await {
                    talos_logging::report_error(&cleanup);
                }
                return Err(error);
            }
        }
        let peer = Arc::new(peer);
        *live = Some(LiveSession {
            cwd,
            peer: peer.clone(),
        });
        Ok(peer)
    }

    fn working_directory(&self, context: &AcpTrustedContextParams) -> AgentResult<PathBuf> {
        if self.context != context.session {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Native Session management does not match its owning Session",
            ));
        }
        let cwd = context
            .working_directory
            .clone()
            .unwrap_or_else(|| context.session.workspace.root.clone());
        if !cwd.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidPath,
                "External Agent working directory must be absolute",
            ));
        }
        Ok(cwd)
    }

    async fn peer_setup(
        &self,
        context: AcpTrustedContextParams,
        initial_context: Option<AgentContext>,
        saved: Option<SessionId>,
    ) -> AgentResult<PeerSetup> {
        let cwd = self.working_directory(&context)?;
        let workspace_root = context.session.workspace.root.clone();
        let trusted_context = match &self.trusted_context_source {
            Some(source) => source(context).await?,
            None => AcpTrustedContext {
                system_prompt_append: None,
                additional_directories: Vec::new(),
            },
        };
        Ok(PeerSetup {
            management_only: false,
            selection_state: Default::default(),
            cwd,
            workspace_root,
            saved,
            fork: None,
            initial_context,
            initial_config: None,
            trusted_context,
        })
    }

    async fn spawn_peer(&self, setup: PeerSetup) -> AgentResult<Peer> {
        let activity = Arc::new(crate::activity::Activity::new(
            self.activity.clone(),
            self.control.clone(),
            Arc::new(crate::output::Output::new(
                self.output_store.clone(),
                self.context.workspace.user_id.clone(),
            )),
        ));
        if let Some(context) = &setup.initial_context {
            activity.begin_turn(&context.turn_id).await;
        }
        *self.interactions.lock().await = Some(activity.clone());
        Peer::start::<P>(
            setup,
            &self.control,
            activity,
            self.resource_resolver.clone(),
        )
        .await
    }

    pub(crate) fn save_peer_binding(&self, cwd: &std::path::Path, peer: &Peer) -> AgentResult<()> {
        Binding {
            cwd: cwd.to_path_buf(),
            session: peer.session_id()?,
            selection_state: peer.selection_state(),
        }
        .save(&self.binding_file)
    }

    pub(crate) async fn manage_native_session(
        &self,
        params: talos_agent::AgentNativeSessionParams,
    ) -> AgentResult<AgentNativeSessionResult> {
        let context = AcpTrustedContextParams {
            session: params.session,
            working_directory: params.working_directory,
        };
        let replaces_binding = matches!(
            params.command,
            AgentNativeSessionCommand::New { .. }
                | AgentNativeSessionCommand::Open { .. }
                | AgentNativeSessionCommand::Fork { .. }
        );
        if replaces_binding && params.expected_history_cursor.completed_turn_id.is_some() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Native history can only be opened or forked into an empty Talos Session",
            ));
        }
        let mode = if matches!(params.command, AgentNativeSessionCommand::SetConfig { .. })
            || (replaces_binding && Binding::load(&self.binding_file)?.is_some())
        {
            PeerMode::Execution
        } else {
            PeerMode::Management
        };
        let peer = self
            .ensure_peer(
                context.clone(),
                None,
                Some(&params.expected_history_cursor),
                mode,
            )
            .await?;
        let setup = match &params.command {
            AgentNativeSessionCommand::New { config_options } => {
                let mut setup = self.peer_setup(context, None, None).await?;
                setup.initial_config = config_options.clone();
                setup
            }
            AgentNativeSessionCommand::Open {
                target,
                config_options,
            } => {
                let source = peer.native_target(target).await?;
                let mut setup = self
                    .peer_setup(context, None, Some(SessionId::V2(source.0.to_string())))
                    .await?;
                setup.initial_config = config_options.clone();
                setup
            }
            AgentNativeSessionCommand::Fork {
                target,
                cursor_id,
                config_options,
            } => {
                let source = peer.native_target(target).await?;
                if let Some(cursor) = cursor_id {
                    peer.require_fork_cursor(&source, cursor).await?;
                }
                let mut setup = self.peer_setup(context, None, None).await?;
                setup.fork = Some((source, cursor_id.clone()));
                setup.initial_config = config_options.clone();
                setup
            }
            command => {
                let targets_current = peer.command_targets_current(command).await?;
                let result = peer.manage_native(command).await?;
                if matches!(result, AgentNativeSessionResult::Configured { .. }) {
                    let cwd = self.working_directory(&context)?;
                    self.save_peer_binding(&cwd, &peer)?;
                }
                // Deletion invalidates the saved binding only after an authoritative ACK.
                // Closing keeps it resumable. Talos history is never cleared here.
                if matches!(
                    command,
                    AgentNativeSessionCommand::Delete { .. }
                        | AgentNativeSessionCommand::Close { .. }
                ) && targets_current
                {
                    drop(peer);
                    self.disconnect_live().await?;
                    if matches!(command, AgentNativeSessionCommand::Delete { .. }) {
                        talos_fs::remove_file(&self.binding_file)?;
                    }
                }
                return Ok(result);
            }
        };
        peer.require_quiescent().await?;
        let fork = setup.fork.is_some();
        // Validate the replacement's negotiated requirements before closing the source.
        peer.validate_setup(&setup)?;
        drop(peer);
        self.close_live().await?;
        let cwd = setup.cwd.clone();
        let imported = setup.saved.is_some() || setup.fork.is_some();
        let initial = setup.initial_config.clone();
        let peer = self.spawn_peer(setup).await?;
        if imported {
            peer.retain_native_model_options();
        }
        if let Some(initial) = &initial {
            for option in initial {
                peer.retain_native_option(&option.config_id);
            }
        }
        let result = match peer.opened_result(fork) {
            Ok(result) => result,
            Err(error) => {
                if let Err(cleanup) = peer.close().await {
                    talos_logging::report_error(&cleanup);
                }
                return Err(error);
            }
        };
        if let Err(error) = self.save_peer_binding(&cwd, &peer) {
            if let Err(cleanup) = peer.close().await {
                talos_logging::report_error(&cleanup);
            }
            return Err(error.context(
                "Native Session setup was acknowledged; inspect native Session history before retrying",
            ));
        }
        *self.live.lock().await = Some(LiveSession {
            cwd,
            peer: Arc::new(peer),
        });
        Ok(result)
    }
}

impl<P> AcpSession<P> {
    async fn disconnect_live(&self) -> AgentResult<()> {
        if let Some(session) = self.live.lock().await.take() {
            self.interactions.lock().await.take();
            let peer = Arc::try_unwrap(session.peer).map_err(|_| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "External Agent activity is still in use",
                )
            })?;
            peer.disconnect().await?;
        }
        Ok(())
    }
}
