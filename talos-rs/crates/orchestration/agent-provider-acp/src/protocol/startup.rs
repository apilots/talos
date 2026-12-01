use super::*;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Client};

impl Startup {
    async fn ready(&self, connection: Connection) -> Result<(), Error> {
        let id = match &connection {
            Connection::V1(_, id) => id.0.to_string(),
            Connection::V2(_, id) => id.0.to_string(),
        };
        self.activity.bind(id).map_err(Error::into_internal_error)?;
        self.activity
            .connected()
            .await
            .map_err(Error::into_internal_error)?;
        self.ready
            .lock()
            .expect("ACP startup poisoned")
            .take()
            .ok_or_else(Error::internal_error)?
            .send(connection)
            .map_err(|_| Error::internal_error())
    }

    async fn v1(self, connection: v1::ConnectionTo<Agent>) -> Result<(), Error> {
        use v1::schema::*;
        let unsupported_context = if self
            .trusted_context
            .system_prompt_append
            .as_ref()
            .is_some_and(|content| !content.is_empty())
        {
            Some("session.systemPrompt")
        } else if !self.trusted_context.additional_directories.is_empty() {
            Some("session.additionalDirectories")
        } else {
            None
        };
        if let Some(capability) = unsupported_context {
            return Err(Error::method_not_found()
                .data(serde_json::json!({"capability":capability,"protocolVersion":1}))
                .into());
        }
        let initialize = connection
            .send_request(InitializeRequest::new(ProtocolVersion::V1))
            .block_task()
            .await?;
        self.input
            .lock()
            .expect("ACP input capabilities poisoned")
            .prompt = Some(NegotiatedPromptCapabilities::V1(
            initialize.agent_capabilities.prompt_capabilities.clone(),
        ));
        let id = match &self.saved {
            None => {
                let session = connection
                    .send_request(NewSessionRequest::new(self.cwd.clone()))
                    .block_task()
                    .await?;
                *self.options.lock().expect("ACP configuration poisoned") =
                    Some(Options::V1(session.config_options.unwrap_or_default()));
                session.session_id
            }
            Some(crate::binding::SessionId::V1(id))
                if initialize.agent_capabilities.load_session =>
            {
                let id = v1::schema::SessionId::new(id.as_str());
                let session = connection
                    .send_request(LoadSessionRequest::new(id.clone(), self.cwd.clone()))
                    .block_task()
                    .await?;
                *self.options.lock().expect("ACP configuration poisoned") =
                    Some(Options::V1(session.config_options.unwrap_or_default()));
                id
            }
            Some(_) => return Err(agent_client_protocol::Error::method_not_found()),
        };
        self.ready(Connection::V1(connection, id)).await
    }

    async fn v2(self, connection: v2::ConnectionTo<Agent>) -> Result<(), Error> {
        use v2::schema::*;
        let initialize = connection
            .send_request(
                InitializeRequest::new(
                    ProtocolVersion::V2,
                    Implementation::new("talos", env!("CARGO_PKG_VERSION")),
                )
                .capabilities(
                    ClientCapabilities::new()
                        .elicitation(
                            ElicitationCapabilities::new()
                                .form(ElicitationFormCapabilities::new())
                                .url(ElicitationUrlCapabilities::new()),
                        )
                        .session(ClientSessionCapabilities::new().commands(
                            CommandsCapabilities::new().skill(CommandsSkillCapabilities::new()),
                        )),
                ),
            )
            .block_task()
            .await?;
        if initialize.capabilities.session.is_none() {
            return Err(agent_client_protocol::Error::invalid_params());
        }
        self.input
            .lock()
            .expect("ACP input capabilities poisoned")
            .prompt = Some(NegotiatedPromptCapabilities::V2(Box::new(
            initialize
                .capabilities
                .session
                .as_ref()
                .and_then(|session| session.prompt.clone())
                .unwrap_or_default(),
        )));
        let mcp = initialize
            .capabilities
            .session
            .as_ref()
            .and_then(|session| session.mcp.as_ref())
            .and_then(|mcp| mcp.acp.as_ref())
            .is_some();
        let capabilities = initialize
            .capabilities
            .session
            .as_ref()
            .expect("validated ACP session capabilities");
        let system_prompt = match &self.trusted_context.system_prompt_append {
            Some(content) if !content.is_empty() && capabilities.system_prompt.is_some() => {
                Some(SystemPrompt::new(vec![ContentBlock::from(content.clone())]))
            }
            Some(content) if !content.is_empty() => {
                return Err(agent_client_protocol::Error::method_not_found()
                    .data(serde_json::json!({"capability":"session.systemPrompt"})))
            }
            _ => None,
        };
        let mut additional_directories = Vec::new();
        for root in std::iter::once(&self.workspace_root)
            .chain(&self.trusted_context.additional_directories)
        {
            if root != &self.cwd
                && !additional_directories
                    .iter()
                    .any(|path: &AbsolutePath| &path.0 == root)
            {
                additional_directories.push(AbsolutePath::new(root.clone()));
            }
        }
        if !additional_directories.is_empty() && capabilities.additional_directories.is_none() {
            return Err(agent_client_protocol::Error::method_not_found()
                .data(serde_json::json!({"capability":"session.additionalDirectories"})));
        }
        let id = match &self.saved {
            None => {
                let request = NewSessionRequest::new(&self.cwd)
                    .additional_directories(additional_directories)
                    .system_prompt(system_prompt);
                let session = if let Some(callbacks) = self.resources.clone().filter(|_| mcp) {
                    connection
                        .build_session_from(request.clone())
                        .with_mcp_server(crate::resources::mcp_server(callbacks))?
                        .start_session()
                        .block_task()
                        .await?
                        .response
                } else {
                    connection.send_request(request).block_task().await?
                };
                *self.options.lock().expect("ACP configuration poisoned") =
                    Some(Options::V2(session.config_options));
                self.input
                    .lock()
                    .expect("ACP input capabilities poisoned")
                    .commands = session.available_commands;
                session.session_id
            }
            Some(crate::binding::SessionId::V2(id)) => {
                let id = v2::schema::SessionId::new(id.as_str());
                self.activity
                    .bind(id.0.to_string())
                    .map_err(Error::into_internal_error)?;
                let (signal, replayed) = oneshot::channel();
                *self.replay.lock().expect("ACP replay poisoned") = Some(signal);
                let request = ResumeSessionRequest::new(id.clone(), &self.cwd)
                    .additional_directories(additional_directories)
                    .system_prompt(system_prompt)
                    .replay_from(ReplayFrom::Start(ReplayFromStart::new()));
                let session = if let Some(callbacks) = self.resources.clone().filter(|_| mcp) {
                    connection
                        .resume_session_from(request)
                        .with_mcp_server(crate::resources::mcp_server(callbacks))?
                        .start_session()
                        .block_task()
                        .await?
                        .response
                } else {
                    connection.send_request(request).block_task().await?
                };
                *self.options.lock().expect("ACP configuration poisoned") =
                    Some(Options::V2(session.config_options));
                self.input
                    .lock()
                    .expect("ACP input capabilities poisoned")
                    .commands = session.available_commands;
                replayed
                    .await
                    .map_err(agent_client_protocol::Error::into_internal_error)?;
                id
            }
            Some(_) => return Err(agent_client_protocol::Error::method_not_found()),
        };
        self.ready(Connection::V2(connection, id)).await
    }

    pub(super) async fn connect<P: AcpLaunch>(self) -> Result<(), Error> {
        let mut connector = Client.protocol_connector();
        if !matches!(self.saved, Some(SessionId::V2(_))) {
            let source = self.clone();
            connector = connector.with_v1(move || {
                let startup = source.clone();
                let updates = startup.updates.clone();
                let interactions = startup.activity.clone();
                let observed = startup.activity.clone();
                let options = startup.options.clone();
                Client
                    .v1()
                    .on_receive_notification(
                        async move |update: v1::schema::SessionNotification, _| {
                            if let v1::schema::SessionUpdate::ConfigOptionUpdate(update) =
                                &update.update
                            {
                                *options.lock().expect("ACP configuration poisoned") =
                                    Some(Options::V1(update.config_options.clone()));
                            }
                            let tool = match &update.update {
                                v1::schema::SessionUpdate::ToolCall(call) => Some(
                                    observed
                                        .legacy_tool(&update.session_id, &call.clone().into())
                                        .await
                                        .map_err(Error::into_internal_error)?,
                                ),
                                v1::schema::SessionUpdate::ToolCallUpdate(tool) => Some(
                                    observed
                                        .legacy_tool(&update.session_id, tool)
                                        .await
                                        .map_err(Error::into_internal_error)?,
                                ),
                                _ => None,
                            };
                            if let Some(tool) = tool {
                                return updates
                                    .send(Update::V1Tool(update.session_id, Box::new(tool)))
                                    .await;
                            }
                            updates.send(Update::V1(Box::new(update))).await
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .on_receive_request(
                        async move |request: v1::schema::RequestPermissionRequest, responder, _| {
                            let permission = crate::permission::Permission::V1(request, responder);
                            interactions
                                .permission(permission)
                                .await
                                .map_err(Error::into_internal_error)
                        },
                        agent_client_protocol::on_receive_request!(),
                    )
                    .with_spawned(move |connection| startup.v1(connection))
            });
        }
        if !matches!(self.saved, Some(SessionId::V1(_))) {
            connector = connector.with_v2(move || {
                let startup = self.clone();
                let updates = startup.updates.clone();
                let interactions = startup.activity.clone();
                let options = startup.options.clone();
                let replay = startup.replay.clone();
                let activity = startup.activity.clone();
                let resource_context = startup.resource_context.clone();
                let input = startup.input.clone();
                let saved = match &startup.saved {
                    Some(SessionId::V2(id)) => Some(v2::schema::SessionId::new(id.as_str())),
                    _ => None,
                };
                Client
                    .v2()
                    .on_receive_notification(
                        async move |update: v2::schema::UpdateSessionNotification, _| {
                            if activity.is_root(&update.session_id) {
                                if let v2::schema::SessionUpdate::AvailableCommandsUpdate(update) =
                                    &update.update
                                {
                                    input
                                        .lock()
                                        .expect("ACP input capabilities poisoned")
                                        .commands = update.available_commands.clone();
                                }
                                if let v2::schema::SessionUpdate::ConfigOptionUpdate(update) =
                                    &update.update
                                {
                                    *options.lock().expect("ACP configuration poisoned") =
                                        Some(Options::V2(update.config_options.clone()));
                                }
                            }
                            if matches!(update.update, v2::schema::SessionUpdate::ReplayComplete(_))
                                && saved.as_ref() == Some(&update.session_id)
                            {
                                if let Some(signal) =
                                    replay.lock().expect("ACP replay poisoned").take()
                                {
                                    let _ = signal.send(());
                                }
                            }
                            activity
                                .update(&update)
                                .await
                                .map_err(Error::into_internal_error)?;
                            if activity.is_root(&update.session_id) && matches!(update.update,v2::schema::SessionUpdate::StateUpdate(v2::schema::StateUpdate::Idle(_))) {
                                resource_context.lock().expect("ACP resource context poisoned").take();
                            }
                            if activity.should_forward(&update).await { updates.send(Update::V2(Box::new(update))).await } else {Ok(())}
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .on_receive_request(
                        async move |request: v2::schema::RequestPermissionRequest, responder, _| {
                            let permission = crate::permission::Permission::V2(request, responder);
                            interactions
                                .permission(permission)
                                .await
                                .map_err(Error::into_internal_error)
                        },
                        agent_client_protocol::on_receive_request!(),
                    )
                    .on_receive_request({
                        let interactions = startup.activity.clone();
                        async move |request: v2::schema::CreateElicitationRequest, responder, _| {
                            interactions.interact(crate::interaction::Interaction::Elicitation(request, responder)).await.map_err(Error::into_internal_error)
                        }
                    }, agent_client_protocol::on_receive_request!())
                    .on_receive_notification({
                        let interactions = startup.activity.clone();
                        async move |notification: v2::schema::CompleteElicitationNotification, _| {
                            interactions.complete_elicitation(&notification.elicitation_id.0).await.map_err(Error::into_internal_error)
                        }
                    }, agent_client_protocol::on_receive_notification!())
                    .with_spawned(move |connection| startup.v2(connection))
            });
        }
        connector
            .connect_to(|| {
                AcpAgent::new(AcpAgentConfig::new(P::EXECUTABLE).args(P::ARGUMENTS.iter().copied()))
            })
            .await
    }
}
