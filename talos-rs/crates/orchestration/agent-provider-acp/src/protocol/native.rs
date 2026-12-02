//! Native management uses the negotiated SDK and the existing Session authorization scope.

use super::native_mapping as mapping;
use super::*;
use agent_client_protocol::v2::schema as acp;
use talos_agent_api::*;

impl Peer {
    fn native_connection(
        &self,
    ) -> AgentResult<(&v2::ConnectionTo<Agent>, Option<&acp::SessionId>)> {
        match &self.connection {
            Connection::V2(connection, id) => Ok((connection, id.as_ref())),
            Connection::V1(..) => Err(unsupported("talos.nativeManagement.v2")),
        }
    }

    fn native_caps(&self) -> AgentResult<acp::SessionCapabilities> {
        self.native_capabilities
            .lock()
            .expect("ACP native capabilities poisoned")
            .clone()
            .ok_or_else(|| unsupported("session"))
    }

    fn native_capabilities(&self) -> AgentNativeSessionCapabilities {
        let caps = self.native_caps().ok();
        let session_supported = caps.is_some();
        let caps = caps.unwrap_or_default();
        let advertised_config = self.options.lock().expect("ACP configuration poisoned").as_ref().is_some_and(|options| matches!(options, Options::V2(options) if options.iter().any(|option| matches!(option.kind, acp::SessionConfigKind::Select(_) | acp::SessionConfigKind::Boolean(_)))));
        AgentNativeSessionCapabilities {
            providers: *self
                .providers_capability
                .lock()
                .expect("ACP provider capabilities poisoned"),
            auth_status: *self
                .auth_status_capability
                .lock()
                .expect("ACP auth capabilities poisoned"),
            cursors: session_supported,
            new: session_supported,
            list: session_supported,
            open: session_supported,
            close: session_supported,
            set_config: advertised_config,
            status: caps.status.is_some(),
            options: caps.options.is_some(),
            set_title: caps.title.is_some(),
            fork: caps.fork.is_some(),
            archive: caps.archive.is_some(),
            delete: caps.delete.is_some(),
        }
    }

    async fn native_list(
        &self,
        cursor: &Option<String>,
        archived: &Option<AgentNativeArchiveFilter>,
    ) -> AgentResult<acp::ListSessionsResponse> {
        let (connection, _) = self.native_connection()?;
        let caps = self.native_caps()?;
        if archived.is_some() && caps.archive.is_none() {
            return Err(unsupported("session.archive"));
        }
        let response = connection
            .send_request(
                acp::ListSessionsRequest::new()
                    .cwd(acp::AbsolutePath::new(self.cwd.clone()))
                    .cursor(cursor.as_deref().map(acp::SessionListCursor::new))
                    .archived(archived.map(mapping::archive_filter)),
            )
            .block_task()
            .await
            .map_err(protocol_error)?;
        if response
            .sessions
            .iter()
            .any(|session| session.cwd.0 != self.cwd)
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Native session list exceeded the authorized workspace",
            ));
        }
        for session in &response.sessions {
            if self.activity.is_child(&session.session_id).await {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Native session list contained a restricted child",
                ));
            }
        }
        Ok(response)
    }

    async fn native_providers(&self) -> AgentResult<acp::ListProvidersResponse> {
        if !*self
            .providers_capability
            .lock()
            .expect("ACP provider capabilities poisoned")
        {
            return Err(unsupported("providers"));
        }
        let (connection, _) = self.native_connection()?;
        connection
            .send_request(acp::ListProvidersRequest::new())
            .block_task()
            .await
            .map_err(protocol_error)
    }

    async fn native_provider(&self, id: &str) -> AgentResult<acp::ProviderInfo> {
        self.native_providers()
            .await?
            .providers
            .into_iter()
            .find(|provider| provider.provider_id.0.as_ref() == id)
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Native provider is not advertised",
                )
            })
    }

    /// Re-read the exact filtered page; caller-supplied cursors are locators, never grants.
    pub(crate) async fn native_target(
        &self,
        target: &AgentNativeSessionTarget,
    ) -> AgentResult<acp::SessionId> {
        let (_, current) = self.native_connection()?;
        let id = match target {
            AgentNativeSessionTarget::Current => current.cloned().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Native Session has no current binding",
                )
            })?,
            AgentNativeSessionTarget::ListEntry {
                session_id,
                page_cursor,
                archived,
            } => {
                let id = acp::SessionId::new(session_id.as_str());
                if self.activity.is_child(&id).await {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Native management cannot mutate a restricted child",
                    ));
                }
                let page = self.native_list(page_cursor, archived).await?;
                if !page.sessions.iter().any(|session| session.session_id == id) {
                    return Err(TalosError::new(
                        ErrorCode::PermissionDenied,
                        "Native session is absent from the authorized workspace page",
                    ));
                }
                id
            }
        };
        if self.activity.is_child(&id).await {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Native management cannot target a restricted child",
            ));
        }
        Ok(id)
    }

    pub(crate) async fn manage_native(
        &self,
        command: &AgentNativeSessionCommand,
    ) -> AgentResult<AgentNativeSessionResult> {
        if matches!(command, AgentNativeSessionCommand::Capabilities) {
            return Ok(AgentNativeSessionResult::Capabilities {
                capabilities: self.native_capabilities(),
            });
        }
        let (connection, current) = self.native_connection()?;
        let global = matches!(
            command,
            AgentNativeSessionCommand::AuthStatus
                | AgentNativeSessionCommand::Providers
                | AgentNativeSessionCommand::SetProvider { .. }
                | AgentNativeSessionCommand::DisableProvider { .. }
        );
        let caps = match self.native_caps() {
            Ok(caps) => caps,
            Err(_) if global => acp::SessionCapabilities::default(),
            Err(error) => return Err(error),
        };
        match command {
            AgentNativeSessionCommand::Capabilities => {
                unreachable!("capability query handled above")
            }
            AgentNativeSessionCommand::Cursors => Ok(AgentNativeSessionResult::Cursors {
                cursors: self.activity.native_cursors().await,
            }),
            AgentNativeSessionCommand::AuthStatus => {
                if !*self
                    .auth_status_capability
                    .lock()
                    .expect("ACP auth capabilities poisoned")
                {
                    return Err(unsupported("auth.status"));
                }
                let response = connection
                    .send_request(acp::AuthStatusRequest::new())
                    .block_task()
                    .await
                    .map_err(protocol_error)?;
                Ok(mapping::auth_status(&response))
            }
            AgentNativeSessionCommand::Providers => {
                let response = self.native_providers().await?;
                Ok(AgentNativeSessionResult::Providers {
                    providers: mapping::providers(&response.providers),
                })
            }
            AgentNativeSessionCommand::SetProvider {
                provider_id,
                api_type,
                base_url,
                headers,
            } => {
                let provider = self.native_provider(provider_id).await?;
                let protocol = mapping::provider_protocol(api_type)?;
                if !provider.supported.contains(&protocol) {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Native provider does not advertise the selected protocol",
                    ));
                }
                connection
                    .send_request(
                        acp::SetProviderRequest::new(
                            provider_id.as_str(),
                            protocol,
                            base_url.clone(),
                        )
                        .headers(headers.clone().into_iter().collect()),
                    )
                    .block_task()
                    .await
                    .map_err(protocol_error)?;
                Ok(AgentNativeSessionResult::ProviderConfigured)
            }
            AgentNativeSessionCommand::DisableProvider { provider_id } => {
                let provider = self.native_provider(provider_id).await?;
                if provider.required {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Required native provider cannot be disabled",
                    ));
                }
                connection
                    .send_request(acp::DisableProviderRequest::new(provider_id.as_str()))
                    .block_task()
                    .await
                    .map_err(protocol_error)?;
                Ok(AgentNativeSessionResult::ProviderDisabled)
            }
            AgentNativeSessionCommand::List { cursor, archived } => {
                let response = self.native_list(cursor, archived).await?;
                Ok(AgentNativeSessionResult::List {
                    data: response.sessions.iter().map(mapping::info).collect(),
                    next_cursor: response.next_cursor.map(|cursor| cursor.0.to_string()),
                })
            }
            AgentNativeSessionCommand::Status { target } => {
                if caps.status.is_none() {
                    return Err(unsupported("session.status"));
                }
                let id = self.native_target(target).await?;
                let response = connection
                    .send_request(acp::SessionStatusRequest::new(id))
                    .block_task()
                    .await
                    .map_err(protocol_error)?;
                let status = match response.status {
                    acp::SessionStatus::Open => AgentNativeSessionStatus::Open,
                    acp::SessionStatus::Saved => AgentNativeSessionStatus::Saved,
                    acp::SessionStatus::Other(kind) => {
                        AgentNativeSessionStatus::Unsupported { kind }
                    }
                    _ => AgentNativeSessionStatus::Unsupported {
                        kind: "unknown".into(),
                    },
                };
                let state = match &response.state {
                    Some(state) => Some(mapping::state(state, &self.output).await?),
                    None => None,
                };
                Ok(AgentNativeSessionResult::Status { status, state })
            }
            AgentNativeSessionCommand::Options { target } => {
                if caps.options.is_none() {
                    return Err(unsupported("session.options"));
                }
                if !self.native_directories.is_empty() && caps.additional_directories.is_none() {
                    return Err(unsupported("session.additionalDirectories"));
                }
                let id = match target {
                    Some(target) => Some(self.native_target(target).await?),
                    None => None,
                };
                let response = connection
                    .send_request(
                        acp::SessionOptionsRequest::new(self.cwd.clone())
                            .additional_directories(self.native_directories.clone())
                            .session_id(id),
                    )
                    .block_task()
                    .await
                    .map_err(protocol_error)?;
                Ok(AgentNativeSessionResult::Options {
                    config_options: mapping::config_options(&response.config_options),
                    available_commands: mapping::commands(&response.available_commands),
                })
            }
            AgentNativeSessionCommand::SetConfig { config_id, value } => {
                if self.management_only {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Native configuration requires an active Session",
                    ));
                }
                let current = current.ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Native Session has no current binding",
                    )
                })?;
                let options = self
                    .options
                    .lock()
                    .expect("ACP configuration poisoned")
                    .clone();
                let Some(Options::V2(options)) = options else {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Native configuration is not advertised",
                    ));
                };
                mapping::validate_config(&options, config_id, value)?;
                let response = connection
                    .send_request(acp::SetSessionConfigOptionRequest::new(
                        current.clone(),
                        config_id.as_str(),
                        mapping::config_value(value),
                    ))
                    .block_task()
                    .await
                    .map_err(protocol_error)?;
                let category = options
                    .iter()
                    .find(|option| option.config_id.0.as_ref() == config_id.as_str())
                    .and_then(|option| option.category.clone());
                self.selection_state
                    .lock()
                    .expect("ACP selection state poisoned")
                    .protect(category.as_ref());
                let result = mapping::config_options(&response.config_options);
                *self.options.lock().expect("ACP configuration poisoned") =
                    Some(Options::V2(response.config_options));
                Ok(AgentNativeSessionResult::Configured {
                    config_options: result,
                })
            }
            AgentNativeSessionCommand::SetTitle { target, title } => {
                if caps.title.is_none() {
                    return Err(unsupported("session.title"));
                }
                let id = self.native_target(target).await?;
                let response = connection
                    .send_request(acp::SetSessionTitleRequest::new(id, title.clone()))
                    .block_task()
                    .await
                    .map_err(protocol_error)?;
                Ok(AgentNativeSessionResult::Title {
                    title: response.title,
                })
            }
            AgentNativeSessionCommand::Archive { target, archived } => {
                if caps.archive.is_none() {
                    return Err(unsupported("session.archive"));
                }
                let id = self.native_target(target).await?;
                if *archived {
                    connection
                        .send_request(acp::ArchiveSessionRequest::new(id))
                        .block_task()
                        .await
                        .map_err(protocol_error)?;
                } else {
                    connection
                        .send_request(acp::UnarchiveSessionRequest::new(id))
                        .block_task()
                        .await
                        .map_err(protocol_error)?;
                }
                Ok(AgentNativeSessionResult::Archived {
                    archived: *archived,
                })
            }
            AgentNativeSessionCommand::Delete { target } => {
                if caps.delete.is_none() {
                    return Err(unsupported("session.delete"));
                }
                let id = self.native_target(target).await?;
                let response = connection
                    .send_request(acp::DeleteSessionRequest::new(id))
                    .block_task()
                    .await;
                ignore_unknown_session(response)?;
                Ok(AgentNativeSessionResult::Deleted)
            }
            AgentNativeSessionCommand::Close { target } => {
                let id = self.native_target(target).await?;
                let response = connection
                    .send_request(acp::CloseSessionRequest::new(id))
                    .block_task()
                    .await;
                ignore_unknown_session(response)?;
                Ok(AgentNativeSessionResult::Closed)
            }
            AgentNativeSessionCommand::New { .. }
            | AgentNativeSessionCommand::Fork { .. }
            | AgentNativeSessionCommand::Open { .. } => Err(TalosError::internal(
                "Native activation requires the Session lifecycle owner",
            )),
        }
    }
}

fn ignore_unknown_session<T>(response: Result<T, Error>) -> AgentResult<()> {
    match response {
        Ok(_) => Ok(()),
        Err(error) if error.code == agent_client_protocol::ErrorCode::RESOURCE_NOT_FOUND => Ok(()),
        Err(error) => Err(protocol_error(error)),
    }
}

pub(super) fn unsupported(capability: &str) -> TalosError {
    protocol_error(Error::method_not_found().data(serde_json::json!({"capability":capability})))
}
