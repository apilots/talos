use super::*;
use talos_agent_api::{
    AgentNativeSessionCommand, AgentNativeSessionResult, AgentNativeSessionTarget,
};

impl Peer {
    pub(crate) fn selection_state(&self) -> crate::configuration::SelectionState {
        self.selection_state
            .lock()
            .expect("ACP selection state poisoned")
            .clone()
    }

    pub(crate) fn retain_native_option(&self, config_id: &str) {
        let category = match self
            .options
            .lock()
            .expect("ACP configuration poisoned")
            .as_ref()
        {
            Some(Options::V2(options)) => options
                .iter()
                .find(|option| option.config_id.0.as_ref() == config_id)
                .and_then(|option| option.category.clone()),
            _ => None,
        };
        self.selection_state
            .lock()
            .expect("ACP selection state poisoned")
            .protect(category.as_ref());
    }

    pub(crate) fn retain_native_model_options(&self) {
        let mut state = self
            .selection_state
            .lock()
            .expect("ACP selection state poisoned");
        state.model_override = true;
        state.reasoning_override = true;
    }

    pub(crate) async fn require_quiescent(&self) -> AgentResult<()> {
        self.activity.require_quiescent().await
    }

    pub(crate) async fn require_fork_cursor(
        &self,
        source: &v2::schema::SessionId,
        cursor_id: &str,
    ) -> AgentResult<()> {
        self.activity.require_fork_cursor(source, cursor_id).await
    }

    pub(crate) fn validate_setup(&self, setup: &PeerSetup) -> AgentResult<()> {
        let capabilities = self
            .native_capabilities
            .lock()
            .expect("ACP native capabilities poisoned");
        let capabilities = capabilities.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Native history management requires ACP v2",
            )
        })?;
        if setup.fork.is_some() && capabilities.fork.is_none() {
            return Err(protocol_error(
                Error::method_not_found().data(serde_json::json!({"capability":"session.fork"})),
            ));
        }
        if let Some(values) = &setup.initial_config {
            if !values.is_empty() && capabilities.options.is_none() {
                return Err(protocol_error(
                    Error::method_not_found()
                        .data(serde_json::json!({"capability":"session.options"})),
                ));
            }
            let mut ids = std::collections::HashSet::new();
            if values.iter().any(|value| !ids.insert(&value.config_id)) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Initial native configuration contains duplicate option identities",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn opened_result(&self, fork: bool) -> AgentResult<AgentNativeSessionResult> {
        let Connection::V2(_, Some(id)) = &self.connection else {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Native history management requires ACP v2",
            ));
        };
        let options = self.options.lock().expect("ACP configuration poisoned");
        let Some(Options::V2(options)) = options.as_ref() else {
            return Err(TalosError::internal(
                "Native Session configuration was not initialized",
            ));
        };
        let config_options = native_mapping::config_options(options);
        let available_commands = native_mapping::commands(
            &self
                .input
                .lock()
                .expect("ACP input capabilities poisoned")
                .commands,
        );
        Ok(if fork {
            AgentNativeSessionResult::Fork {
                session_id: id.0.to_string(),
                config_options,
                available_commands,
            }
        } else {
            AgentNativeSessionResult::Opened {
                session_id: id.0.to_string(),
                config_options,
                available_commands,
            }
        })
    }

    pub(crate) fn command_targets_current(&self, command: &AgentNativeSessionCommand) -> bool {
        let Connection::V2(_, Some(current)) = &self.connection else {
            return false;
        };
        match command {
            AgentNativeSessionCommand::Delete { target }
            | AgentNativeSessionCommand::Close { target } => match target {
                AgentNativeSessionTarget::Current => true,
                AgentNativeSessionTarget::ListEntry { session_id, .. } => {
                    current.0.as_ref() == session_id
                }
            },
            _ => false,
        }
    }
}
