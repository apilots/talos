//! Typed native management requests, without invoking or interpreting vendor commands.
mod types;
use std::collections::BTreeMap;
use talos_sdk::{
    AgentNativeArchiveFilter, AgentNativeConfigValue, AgentNativeInitialConfigOption,
    AgentNativeLlmProtocol, AgentNativeSessionCommand, AgentNativeSessionTarget, ErrorCode,
    GatewayClient, NativeSessionRequest, SessionCreateRequest, TalosError, TalosResult,
};
pub(super) use types::NativeSessionCmd;
use types::*;

pub(super) async fn execute(
    client: &mut impl GatewayClient,
    command: NativeSessionCmd,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    match command.command {
        NativeCommands::CreateDestination(args) => {
            if command.session.is_some() {
                return Err(invalid("Use --session-id when creating an empty destination.").into());
            }
            let model_selection = if let Some(model) = args.model {
                let catalog = client
                    .list_models(talos_sdk::ModelListRequest {
                        node_id: args.node.clone(),
                    })
                    .await?;
                Some(
                    talos_tui::selection_for_key(&catalog.models, &model, None).ok_or_else(
                        || invalid("The model is unavailable in this Computer's catalog."),
                    )?,
                )
            } else {
                None
            };
            let session = client
                .create_session(SessionCreateRequest {
                    node_id: args.node,
                    session_id: args
                        .session_id
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    model_selection,
                    user_permission_mode: None,
                    project_id: args.project,
                    current_directory: args.current_directory,
                })
                .await?;
            Ok(serde_json::to_value(session)?)
        }
        NativeCommands::Manage(operation) => {
            let request = management_request(command.session, operation)?;
            Ok(serde_json::to_value(
                client.manage_native_session(request).await?,
            )?)
        }
    }
}

fn invalid(message: &str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}

fn management_request(
    session: Option<String>,
    operation: ManagementCommands,
) -> TalosResult<NativeSessionRequest> {
    let session_id = session
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| invalid("Provide --session with an authorized Talos anchor."))?;
    let command = match operation {
        ManagementCommands::Capabilities => AgentNativeSessionCommand::Capabilities,
        ManagementCommands::Providers => AgentNativeSessionCommand::Providers,
        ManagementCommands::AuthStatus => AgentNativeSessionCommand::AuthStatus,
        ManagementCommands::Cursors => AgentNativeSessionCommand::Cursors,
        ManagementCommands::DisableProvider { provider_id } => {
            AgentNativeSessionCommand::DisableProvider { provider_id }
        }
        ManagementCommands::SetProvider {
            provider_id,
            api_type,
            base_url,
            header,
        } => {
            let mut headers = BTreeMap::new();
            for pair in header.chunks_exact(2) {
                if headers.insert(pair[0].clone(), pair[1].clone()).is_some() {
                    return Err(invalid("Supply each header only once."));
                }
            }
            AgentNativeSessionCommand::SetProvider {
                provider_id,
                api_type: api_type.into(),
                base_url,
                headers,
            }
        }
        ManagementCommands::New(setup) => AgentNativeSessionCommand::New {
            config_options: setup.options()?,
        },
        ManagementCommands::List { cursor, archived } => AgentNativeSessionCommand::List {
            cursor,
            archived: Some(archived.into()),
        },
        ManagementCommands::Status(target) => AgentNativeSessionCommand::Status {
            target: target.target(),
        },
        ManagementCommands::Options { target, defaults } => AgentNativeSessionCommand::Options {
            target: (!defaults).then(|| target.target()),
        },
        ManagementCommands::SetConfig { config_id, value } => {
            AgentNativeSessionCommand::SetConfig {
                config_id,
                value: value.value()?,
            }
        }
        ManagementCommands::SetTitle { target, title } => AgentNativeSessionCommand::SetTitle {
            target: target.target(),
            title,
        },
        ManagementCommands::Fork {
            target,
            cursor_id,
            setup,
        } => AgentNativeSessionCommand::Fork {
            target: target.target(),
            cursor_id,
            config_options: setup.options()?,
        },
        ManagementCommands::Open { target, setup } => AgentNativeSessionCommand::Open {
            target: target.target(),
            config_options: setup.options()?,
        },
        ManagementCommands::Archive(target) => AgentNativeSessionCommand::Archive {
            target: target.target(),
            archived: true,
        },
        ManagementCommands::Unarchive(target) => AgentNativeSessionCommand::Archive {
            target: target.target(),
            archived: false,
        },
        ManagementCommands::Delete(target) => AgentNativeSessionCommand::Delete {
            target: target.target(),
        },
        ManagementCommands::Close(target) => AgentNativeSessionCommand::Close {
            target: target.target(),
        },
    };
    Ok(NativeSessionRequest {
        session_id,
        command,
    })
}

impl TargetArgs {
    fn target(self) -> AgentNativeSessionTarget {
        let page_cursor = if self.first_page {
            None
        } else {
            self.page_cursor
        };
        match self.target_id {
            None => AgentNativeSessionTarget::Current,
            Some(session_id) => AgentNativeSessionTarget::ListEntry {
                session_id,
                page_cursor,
                archived: self.archived.map(Into::into),
            },
        }
    }
}
impl ConfigValueArgs {
    fn value(self) -> TalosResult<AgentNativeConfigValue> {
        config_value(self.value_id, self.boolean)
    }
}
fn config_value(id: Option<String>, boolean: Option<bool>) -> TalosResult<AgentNativeConfigValue> {
    match (id, boolean) {
        (Some(value), None) => Ok(AgentNativeConfigValue::Id { value }),
        (None, Some(value)) => Ok(AgentNativeConfigValue::Boolean { value }),
        _ => Err(invalid("Choose exactly one of --value-id or --boolean.")),
    }
}
impl InitialConfigArgs {
    fn options(self) -> TalosResult<Option<Vec<AgentNativeInitialConfigOption>>> {
        self.config_id
            .map(|config_id| {
                Ok(vec![AgentNativeInitialConfigOption {
                    config_id,
                    value: config_value(self.value_id, self.boolean)?,
                }])
            })
            .transpose()
    }
}
impl From<ArchiveFilter> for AgentNativeArchiveFilter {
    fn from(value: ArchiveFilter) -> Self {
        match value {
            ArchiveFilter::Exclude => Self::Exclude,
            ArchiveFilter::Include => Self::Include,
            ArchiveFilter::Only => Self::Only,
        }
    }
}
impl From<LlmProtocol> for AgentNativeLlmProtocol {
    fn from(value: LlmProtocol) -> Self {
        match value {
            LlmProtocol::Anthropic => Self::Anthropic,
            LlmProtocol::OpenAi => Self::OpenAi,
            LlmProtocol::Azure => Self::Azure,
            LlmProtocol::Vertex => Self::Vertex,
            LlmProtocol::Bedrock => Self::Bedrock,
        }
    }
}

#[cfg(test)]
#[path = "native_session_tests.rs"]
mod tests;
