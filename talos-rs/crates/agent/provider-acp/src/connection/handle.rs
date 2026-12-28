use std::path::Path;
use std::sync::Arc;

use agent_client_protocol::v2::{schema, ConnectionTo};
use agent_client_protocol::{Agent, Error};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use tokio::sync::{mpsc, oneshot, watch};

use super::routing::{drain_replay, Attachment, AttachmentResult};
use super::{await_ready, register, Handle, Incoming, NativeSession, Peer, Session, SessionWork};

fn system_prompt(text: String) -> schema::SystemPrompt {
    schema::SystemPrompt::new(vec![schema::ContentBlock::from(text)])
}

impl Handle {
    // The SDK can still be reaping the process after its transport is lost.
    pub(crate) fn disconnected(&self) -> bool {
        match &self.peer {
            Peer::V2(peer, _) => peer.is_incoming_closed() || peer.termination().is_some(),
            Peer::V1(peer) => {
                peer.connection.is_incoming_closed() || peer.connection.termination().is_some()
            }
        }
    }

    pub(super) fn v2(&self) -> AgentResult<&ConnectionTo<Agent>> {
        match &self.peer {
            Peer::V2(connection, _) => Ok(connection),
            Peer::V1(_) => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Operation requires ACP V2",
            )),
        }
    }

    pub(crate) fn capabilities(&self) -> talos_types::AgentSessionCapabilities {
        let v2 = matches!(self.peer, Peer::V2(..));
        let dynamic_input = v2 || matches!(&self.peer, Peer::V1(peer) if peer.concurrent_prompt);
        talos_types::AgentSessionCapabilities {
            dynamic_input,
            background_work: v2,
            native_history: match &self.peer {
                Peer::V1(peer) => peer.capabilities.load_session,
                Peer::V2(..) => true,
            },
            account_status: match &self.peer {
                Peer::V1(peer) => peer.capabilities.auth.status.is_some(),
                Peer::V2(_, init) => {
                    init.capabilities
                        .auth
                        .as_ref()
                        .is_some_and(|a| a.status.is_some())
                        || init.capabilities.quota.is_some()
                }
            },
        }
    }

    pub(crate) fn supports_system_prompt(&self) -> bool {
        match &self.peer {
            Peer::V1(peer) => peer
                .capabilities
                .session_capabilities
                .system_prompt
                .is_some(),
            Peer::V2(_, init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|s| s.system_prompt.is_some()),
        }
    }

    pub(crate) fn can_close_session(&self) -> bool {
        match &self.peer {
            Peer::V2(..) => true,
            Peer::V1(peer) => peer.can_close(),
        }
    }

    pub(crate) fn supports_move(&self, kind: talos_types::AgentProviderKind) -> bool {
        use talos_types::AgentProviderKind::*;
        match (&self.peer, kind) {
            (Peer::V2(_, init), Codex | Claude) => {
                let adapter = if kind == Codex {
                    crate::provisioning::CODEX
                } else {
                    crate::provisioning::CLAUDE
                };
                self.can_fork() && adapter.matches(&init.info.name, &init.info.version)
            }
            (Peer::V1(peer), Antigravity) => {
                peer.can_close()
                    && peer.capabilities.load_session
                    && peer.capabilities.session_capabilities.resume.is_some()
                    && peer.info.as_ref().is_some_and(|info| {
                        info.name == "Antigravity ACP Server" && info.version == "1.6.4"
                    })
            }
            _ => false,
        }
    }

    pub(crate) fn can_fork(&self) -> bool {
        match &self.peer {
            Peer::V1(peer) => {
                peer.capabilities.load_session
                    && peer.capabilities.session_capabilities.fork.is_some()
            }
            Peer::V2(_, init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|s| s.fork.is_some()),
        }
    }

    pub(crate) fn prompt_capabilities(&self) -> schema::PromptCapabilities {
        let initialize = match &self.peer {
            Peer::V2(_, initialize) => initialize,
            Peer::V1(v1) => return v1.prompt_capabilities(),
        };
        initialize
            .capabilities
            .session
            .as_ref()
            .and_then(|session| session.prompt.clone())
            .unwrap_or_default()
    }

    pub(crate) fn owns_work(&self, id: &str, work: &SessionWork) -> bool {
        self.routes
            .lock()
            .unwrap()
            .get(id)
            .and_then(|route| route.work.as_ref())
            .is_some_and(|attached| Arc::ptr_eq(attached, work))
    }

    // Start observing only after setup/replay so a fork cannot inherit a replayed title.
    pub(crate) fn observe_title(&self, id: &str, prompt: &[schema::ContentBlock]) {
        if let Some(route) = self.routes.lock().unwrap().get_mut(id) {
            if route.title.is_none() {
                route.fallback_title = prompt.iter().find_map(|block| match block {
                    schema::ContentBlock::Text(text) => crate::prompt::native_title(&text.text),
                    _ => None,
                });
                route.title = Some(watch::Sender::new(None));
            }
        }
    }

    pub(crate) async fn title(&self, id: &str) -> Option<String> {
        let (mut title, fallback) = {
            let mut routes = self.routes.lock().unwrap();
            let route = routes.get_mut(id)?;
            let title = route.title.as_ref()?;
            if route.title_checked {
                return title
                    .borrow()
                    .clone()
                    .or_else(|| route.fallback_title.clone());
            }
            route.title_checked = true;
            (title.subscribe(), route.fallback_title.clone())
        };
        // Only the first lookup allows a short grace period after idle.
        // Later updates stay available for the next successful settlement.
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            title.wait_for(Option::is_some),
        )
        .await;
        let current = title.borrow().clone().or(fallback);
        current
    }

    pub(crate) fn options(&self, id: &str) -> Option<Vec<schema::SessionConfigOption>> {
        self.routes
            .lock()
            .unwrap()
            .get(id)
            .map(|route| route.config_options.lock().unwrap().clone())
    }

    pub(crate) async fn create(
        &self,
        cwd: &Path,
        work: SessionWork,
        instructions: Option<String>,
    ) -> AgentResult<NativeSession> {
        match &self.peer {
            Peer::V1(peer) => peer.create(&self.routes, cwd, instructions).await,
            Peer::V2(..) => self.start(cwd, None, work, instructions).await,
        }
    }

    pub(crate) async fn fork(
        &self,
        source: &str,
        cwd: &Path,
        cursor: schema::CursorId,
    ) -> AgentResult<String> {
        if let Peer::V1(peer) = &self.peer {
            return peer.fork(source, cwd, cursor).await;
        }
        let request = schema::ForkSessionRequest::new(source.to_owned(), cwd).cursor_id(cursor);
        let native = self
            .start(cwd, Some(request), Default::default(), None)
            .await?;
        native.session.close().await.map_err(crate::sdk_error)?;
        Ok(native.session.session_id().to_string())
    }

    async fn start(
        &self,
        cwd: &Path,
        fork: Option<schema::ForkSessionRequest>,
        work: SessionWork,
        instructions: Option<String>,
    ) -> AgentResult<NativeSession> {
        let routes = self.routes.clone();
        let (ready_tx, ready) = oneshot::channel();
        // The ordered response callback installs the native route before the
        // SDK dispatches later updates, even when the agent completes quickly.
        let pending = match fork {
            Some(request) => self
                .v2()?
                .fork_session_from(request)
                .start_session()
                .map(|setup| {
                    Ok((
                        setup.session,
                        setup.response.config_options,
                        setup.response.available_commands,
                    ))
                }),
            None => self
                .v2()?
                .build_session_from(
                    schema::NewSessionRequest::new(cwd)
                        .system_prompt(instructions.map(system_prompt)),
                )
                .start_session()
                .map(|setup| {
                    Ok((
                        setup.session,
                        setup.response.config_options,
                        setup.response.available_commands,
                    ))
                }),
        };
        pending
            .on_receiving_result(async move |result| {
                let result = result.and_then(|(session, options, available_commands)| {
                    let (incoming, config_options, guard) =
                        register(&routes, session.session_id(), options, Some(work), None)?;
                    Ok(NativeSession {
                        session: Session::v2(session),
                        incoming,
                        config_options,
                        available_commands,
                        initial_usage: None,
                        _route: guard,
                    })
                });
                if let Err(Ok(native)) = ready_tx.send(result) {
                    native.session.close_detached();
                }
                Ok(())
            })
            .map_err(crate::sdk_error)?;
        await_ready(ready).await
    }

    // The SDK callback, not the caller, owns the reservation during setup.
    // A cancelled waiter drops the Attachment even if setup completes later.
    fn attach(
        &self,
        id: &str,
        cwd: &Path,
        work: Option<SessionWork>,
        instructions: Option<String>,
    ) -> AgentResult<(mpsc::Receiver<Incoming>, AttachmentResult)> {
        let id = schema::SessionId::from(id.to_owned());
        let replay = work.is_none();
        let work = matches!(self.peer, Peer::V2(..)).then(|| work.unwrap_or_default());
        let (incoming, options, guard) =
            register(&self.routes, &id, vec![], work, None).map_err(crate::sdk_error)?;
        let (ready_tx, ready) = oneshot::channel();
        let finish = async move |result: Result<
            (
                Session,
                Vec<schema::SessionConfigOption>,
                Vec<schema::AvailableCommand>,
            ),
            Error,
        >| {
            let result = result.map(|(session, config, available_commands)| {
                *options.lock().unwrap() = config;
                Attachment {
                    session,
                    available_commands,
                    route: Some(guard),
                }
            });
            let _ = ready_tx.send(result);
            Ok(())
        };
        match &self.peer {
            Peer::V2(peer, _) => {
                let mut request = schema::ResumeSessionRequest::new(id, cwd)
                    .system_prompt(instructions.map(system_prompt));
                if replay {
                    request = request.replay_from(schema::ReplayFrom::Start(Default::default()));
                }
                peer.resume_session_from(request)
                    .start_session()
                    .map(|setup| {
                        Ok((
                            Session::v2(setup.session),
                            setup.response.config_options,
                            setup.response.available_commands,
                        ))
                    })
                    .on_receiving_result(finish)
            }
            Peer::V1(peer) => peer
                .resume(&self.routes, cwd, id, replay, instructions)?
                .map(|(session, config)| Ok((session, config, Vec::new())))
                .on_receiving_result(finish),
        }
        .map_err(crate::sdk_error)?;
        Ok((incoming, ready))
    }

    pub(crate) async fn replay(
        &self,
        id: &str,
        cwd: &Path,
        mut observe: impl FnMut(schema::SessionUpdate),
    ) -> AgentResult<()> {
        let (mut incoming, ready) = self.attach(id, cwd, None, None)?;
        let mut complete = false;
        let mut attachment = drain_replay(&mut incoming, ready, |update| {
            if matches!(update, schema::SessionUpdate::ReplayComplete(_)) {
                complete = true;
            } else if !complete {
                observe(update);
            }
        })
        .await?;
        await_ready(attachment.close()).await?;
        if !complete && matches!(self.peer, Peer::V2(..)) {
            return Err(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "Incomplete native Session replay",
            ));
        }
        Ok(())
    }

    pub(crate) async fn resume(
        &self,
        id: &str,
        cwd: &Path,
        work: SessionWork,
        instructions: Option<String>,
    ) -> AgentResult<NativeSession> {
        let (mut incoming, ready) = self.attach(id, cwd, Some(work), instructions)?;
        let mut replayed_commands = None;
        let mut initial_usage = None;
        let attachment = match self.peer {
            Peer::V1(_) => {
                drain_replay(&mut incoming, ready, |update| match update {
                    schema::SessionUpdate::AvailableCommandsUpdate(commands) => {
                        replayed_commands = Some(commands.available_commands);
                    }
                    schema::SessionUpdate::UsageUpdate(usage) => {
                        let current = initial_usage.get_or_insert_with(schema::UsageUpdate::new);
                        if !usage.used.is_undefined() {
                            current.used = usage.used;
                        }
                        if !usage.size.is_undefined() {
                            current.size = usage.size;
                        }
                    }
                    _ => {}
                })
                .await?
            }
            Peer::V2(..) => await_ready(ready).await?,
        };
        Ok(attachment.into_live(incoming, replayed_commands, initial_usage))
    }
}
