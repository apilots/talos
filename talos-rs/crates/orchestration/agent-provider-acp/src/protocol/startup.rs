use super::*;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Client};

impl Startup {
    async fn ready(&self, connection: Connection) -> Result<(), Error> {
        if !self.management_only {
            let id = match &connection {
                Connection::V1(_, id) => id.0.to_string(),
                Connection::V2(_, Some(id)) => id.0.to_string(),
                Connection::V2(_, None) => {
                    return Err(agent_client_protocol::Error::internal_error())
                }
            };
            self.activity
                .bind(id)
                .map_err(agent_client_protocol::Error::into_internal_error)?;
            self.activity
                .connected()
                .await
                .map_err(agent_client_protocol::Error::into_internal_error)?;
        }
        self.ready
            .lock()
            .expect("ACP startup poisoned")
            .take()
            .ok_or_else(agent_client_protocol::Error::internal_error)?
            .send(connection)
            .map_err(|_| agent_client_protocol::Error::internal_error())
    }

    async fn v1(self, connection: v1::ConnectionTo<Agent>) -> Result<(), Error> {
        use v1::schema::*;
        let initialize = connection
            .send_request(InitializeRequest::new(ProtocolVersion::V1))
            .block_task()
            .await?;
        let capabilities = &initialize.agent_capabilities.session_capabilities;
        let prompt = self
            .trusted_context
            .system_prompt_append
            .as_ref()
            .filter(|value| !value.is_empty());
        if prompt.is_some() && capabilities.system_prompt.is_none() {
            return Err(agent_client_protocol::Error::method_not_found().data(
                serde_json::json!({"capability":"session.systemPrompt","protocolVersion":1}),
            ));
        }
        if !self.native_directories.is_empty() && capabilities.additional_directories.is_none() {
            return Err(agent_client_protocol::Error::method_not_found().data(serde_json::json!({"capability":"session.additionalDirectories","protocolVersion":1})));
        }
        if self.fork.is_some()
            || self
                .initial_config
                .as_ref()
                .is_some_and(|values| !values.is_empty())
        {
            return Err(agent_client_protocol::Error::method_not_found()
                .data(serde_json::json!({"capability":"nativeManagement","protocolVersion":1})));
        }
        let system_prompt =
            prompt.map(|content| SystemPrompt::new(vec![ContentBlock::from(content.clone())]));
        let additional_directories = self
            .native_directories
            .iter()
            .map(|path| path.0.clone())
            .collect::<Vec<_>>();
        self.input
            .lock()
            .expect("ACP input capabilities poisoned")
            .prompt = Some(NegotiatedPromptCapabilities::V1(
            initialize.agent_capabilities.prompt_capabilities.clone(),
        ));
        let id = match &self.saved {
            None => {
                let session = connection
                    .send_request(
                        NewSessionRequest::new(self.cwd.clone())
                            .additional_directories(additional_directories.clone())
                            .system_prompt(system_prompt.clone()),
                    )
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
                    .send_request(
                        LoadSessionRequest::new(id.clone(), self.cwd.clone())
                            .additional_directories(additional_directories)
                            .system_prompt(system_prompt),
                    )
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
        *self
            .native_capabilities
            .lock()
            .expect("ACP native capabilities poisoned") = initialize.capabilities.session.clone();
        *self
            .providers_capability
            .lock()
            .expect("ACP provider capabilities poisoned") =
            initialize.capabilities.providers.is_some();
        *self
            .auth_status_capability
            .lock()
            .expect("ACP auth status capabilities poisoned") = initialize
            .capabilities
            .auth
            .as_ref()
            .and_then(|auth| auth.status.as_ref())
            .is_some();
        if self.management_only {
            let id = match &self.saved {
                Some(crate::binding::SessionId::V2(id)) => {
                    Some(v2::schema::SessionId::new(id.as_str()))
                }
                None => None,
                _ => return Err(agent_client_protocol::Error::method_not_found()),
            };
            return self.ready(Connection::V2(connection, id)).await;
        }
        let capabilities = initialize
            .capabilities
            .session
            .as_ref()
            .ok_or_else(agent_client_protocol::Error::invalid_params)?;
        let config_options = self
            .initial_config
            .as_deref()
            .map(native_mapping::init_values)
            .unwrap_or_default();
        if !config_options.is_empty() && capabilities.options.is_none() {
            return Err(agent_client_protocol::Error::method_not_found()
                .data(serde_json::json!({"capability":"session.options"})));
        }
        if self.fork.is_some() && capabilities.fork.is_none() {
            return Err(agent_client_protocol::Error::method_not_found()
                .data(serde_json::json!({"capability":"session.fork"})));
        }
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
        let additional_directories = self.native_directories.clone();
        if !additional_directories.is_empty() && capabilities.additional_directories.is_none() {
            return Err(agent_client_protocol::Error::method_not_found()
                .data(serde_json::json!({"capability":"session.additionalDirectories"})));
        }
        let id = match &self.saved {
            None if self.fork.is_some() => {
                let (source, cursor) = self.fork.as_ref().expect("validated fork setup");
                let request = ForkSessionRequest::new(source.clone(), &self.cwd)
                    .cursor_id(cursor.as_ref().map(|id| CursorId::new(id.as_str())))
                    .additional_directories(additional_directories)
                    .system_prompt(system_prompt)
                    .config_options(config_options);
                let session = if let Some(callbacks) = self.resources.clone().filter(|_| mcp) {
                    connection
                        .fork_session_from(request)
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
            None => {
                let request = NewSessionRequest::new(&self.cwd)
                    .additional_directories(additional_directories)
                    .system_prompt(system_prompt)
                    .config_options(config_options);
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
                    .map_err(agent_client_protocol::Error::into_internal_error)?;
                let (signal, replayed) = oneshot::channel();
                *self.replay.lock().expect("ACP replay poisoned") = Some(signal);
                let request = ResumeSessionRequest::new(id.clone(), &self.cwd)
                    .additional_directories(additional_directories)
                    .system_prompt(system_prompt)
                    .replay_from(ReplayFrom::Start(ReplayFromStart::new()))
                    .config_options(config_options);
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
        self.ready(Connection::V2(connection, Some(id))).await
    }

    pub(super) async fn connect<P: AcpLaunch>(self) -> Result<(), Error> {
        let mut connector = Client.protocol_connector();
        if !matches!(self.saved, Some(crate::binding::SessionId::V2(_)))
            && self.fork.is_none()
            && !self.management_only
        {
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
                                        .map_err(
                                            agent_client_protocol::Error::into_internal_error,
                                        )?,
                                ),
                                v1::schema::SessionUpdate::ToolCallUpdate(tool) => Some(
                                    observed
                                        .legacy_tool(&update.session_id, tool)
                                        .await
                                        .map_err(
                                            agent_client_protocol::Error::into_internal_error,
                                        )?,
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
                                .map_err(agent_client_protocol::Error::into_internal_error)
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
                let management_only = startup.management_only;
                let saved = match &startup.saved {
                    Some(crate::binding::SessionId::V2(id)) => Some(v2::schema::SessionId::new(id.as_str())),
                    _ => None,
                };
                Client
                    .v2()
                    .on_receive_notification(
                        async move |update: v2::schema::UpdateSessionNotification, _| {
                            if management_only { return Ok(()); }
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
                                .map_err(agent_client_protocol::Error::into_internal_error)?;
                            if activity.is_root(&update.session_id) && matches!(update.update,v2::schema::SessionUpdate::StateUpdate(v2::schema::StateUpdate::Idle(_))) {
                                resource_context.lock().expect("ACP resource context poisoned").take();
                            }
                            if activity.should_forward(&update).await { updates.send(Update::V2(Box::new(update))).await } else {Ok(())}
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .on_receive_request(
                        async move |request: v2::schema::RequestPermissionRequest, responder, _| {
                            if management_only { return Err(agent_client_protocol::Error::method_not_found()); }
                            let permission = crate::permission::Permission::V2(request, responder);
                            interactions
                                .permission(permission)
                                .await
                                .map_err(agent_client_protocol::Error::into_internal_error)
                        },
                        agent_client_protocol::on_receive_request!(),
                    )
                    .on_receive_request({
                        let interactions = startup.activity.clone();
                        async move |request: v2::schema::CreateElicitationRequest, responder, _| {
                            if management_only { return Err(agent_client_protocol::Error::method_not_found()); }
                            interactions.interact(crate::interaction::Interaction::Elicitation(request, responder)).await.map_err(agent_client_protocol::Error::into_internal_error)
                        }
                    }, agent_client_protocol::on_receive_request!())
                    .on_receive_notification({
                        let interactions = startup.activity.clone();
                        async move |notification: v2::schema::CompleteElicitationNotification, _| {
                            interactions.complete_elicitation(&notification.elicitation_id.0).await.map_err(agent_client_protocol::Error::into_internal_error)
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
