//! Typed native history and configuration over the existing Harness transports.

mod config;
mod provider;
mod result;
mod state;

use agent_pb as pb;
use talos_agent_api::*;
use talos_error::{ErrorCode, TalosError, TalosResult};

use config::{decode_value, encode_value};
pub use result::{decode_result, encode_result};

pub fn encode_command(value: AgentNativeSessionCommand) -> pb::AgentNativeSessionCommand {
    use pb::agent_native_session_command::Command;
    pb::AgentNativeSessionCommand {
        command: Some(match value {
            AgentNativeSessionCommand::Capabilities => Command::Capabilities(pb::Empty {}),
            AgentNativeSessionCommand::Providers => Command::Providers(pb::Empty {}),
            AgentNativeSessionCommand::Cursors => Command::Cursors(pb::Empty {}),
            AgentNativeSessionCommand::AuthStatus => Command::AuthStatus(pb::Empty {}),
            AgentNativeSessionCommand::DisableProvider { provider_id } => {
                Command::DisableProviderId(provider_id)
            }
            AgentNativeSessionCommand::SetProvider {
                provider_id,
                api_type,
                base_url,
                headers,
            } => Command::SetProvider(pb::AgentNativeSetProviderCommand {
                provider_id,
                api_type: Some(provider::encode_protocol(api_type)),
                base_url,
                headers: headers.into_iter().collect(),
            }),
            AgentNativeSessionCommand::New { config_options } => {
                Command::New(pb::AgentNativeSessionNewCommand {
                    config_options: config_options.map(encode_initial),
                })
            }
            AgentNativeSessionCommand::List { cursor, archived } => {
                Command::List(pb::AgentNativeSessionListCommand {
                    cursor,
                    archived: archived.map(encode_archive),
                })
            }
            AgentNativeSessionCommand::Status { target } => Command::Status(encode_target(target)),
            AgentNativeSessionCommand::Options { target } => {
                Command::Options(pb::AgentNativeSessionOptionsCommand {
                    target: target.map(encode_target),
                })
            }
            AgentNativeSessionCommand::SetConfig { config_id, value } => {
                Command::SetConfig(pb::AgentNativeSessionSetConfigCommand {
                    config_id,
                    value: Some(encode_value(value)),
                })
            }
            AgentNativeSessionCommand::SetTitle { target, title } => {
                Command::SetTitle(pb::AgentNativeSessionSetTitleCommand {
                    target: Some(encode_target(target)),
                    title,
                })
            }
            AgentNativeSessionCommand::Fork {
                target,
                cursor_id,
                config_options,
            } => Command::Fork(pb::AgentNativeSessionForkCommand {
                target: Some(encode_target(target)),
                cursor_id,
                config_options: config_options.map(encode_initial),
            }),
            AgentNativeSessionCommand::Archive { target, archived } => {
                Command::Archive(pb::AgentNativeSessionArchiveCommand {
                    target: Some(encode_target(target)),
                    archived,
                })
            }
            AgentNativeSessionCommand::Delete { target } => Command::Delete(encode_target(target)),
            AgentNativeSessionCommand::Close { target } => Command::Close(encode_target(target)),
            AgentNativeSessionCommand::Open {
                target,
                config_options,
            } => Command::Open(pb::AgentNativeSessionOpenCommand {
                target: Some(encode_target(target)),
                config_options: config_options.map(encode_initial),
            }),
        }),
    }
}

pub fn decode_command(
    value: pb::AgentNativeSessionCommand,
) -> TalosResult<AgentNativeSessionCommand> {
    use pb::agent_native_session_command::Command;
    Ok(match value.command.ok_or_else(invalid)? {
        Command::Capabilities(_) => AgentNativeSessionCommand::Capabilities,
        Command::Providers(_) => AgentNativeSessionCommand::Providers,
        Command::Cursors(_) => AgentNativeSessionCommand::Cursors,
        Command::AuthStatus(_) => AgentNativeSessionCommand::AuthStatus,
        Command::DisableProviderId(provider_id) => {
            AgentNativeSessionCommand::DisableProvider { provider_id }
        }
        Command::SetProvider(value) => AgentNativeSessionCommand::SetProvider {
            provider_id: value.provider_id,
            api_type: provider::decode_protocol(value.api_type.ok_or_else(invalid)?)?,
            base_url: value.base_url,
            headers: value.headers.into_iter().collect(),
        },
        Command::New(value) => AgentNativeSessionCommand::New {
            config_options: value.config_options.map(decode_initial).transpose()?,
        },
        Command::List(value) => AgentNativeSessionCommand::List {
            cursor: value.cursor,
            archived: value.archived.map(decode_archive).transpose()?,
        },
        Command::Status(target) => AgentNativeSessionCommand::Status {
            target: decode_target(target)?,
        },
        Command::Options(value) => AgentNativeSessionCommand::Options {
            target: value.target.map(decode_target).transpose()?,
        },
        Command::SetConfig(value) => AgentNativeSessionCommand::SetConfig {
            config_id: value.config_id,
            value: decode_value(value.value.ok_or_else(invalid)?)?,
        },
        Command::SetTitle(value) => AgentNativeSessionCommand::SetTitle {
            target: decode_target(value.target.ok_or_else(invalid)?)?,
            title: value.title,
        },
        Command::Fork(value) => AgentNativeSessionCommand::Fork {
            target: decode_target(value.target.ok_or_else(invalid)?)?,
            cursor_id: value.cursor_id,
            config_options: value.config_options.map(decode_initial).transpose()?,
        },
        Command::Archive(value) => AgentNativeSessionCommand::Archive {
            target: decode_target(value.target.ok_or_else(invalid)?)?,
            archived: value.archived,
        },
        Command::Delete(target) => AgentNativeSessionCommand::Delete {
            target: decode_target(target)?,
        },
        Command::Close(target) => AgentNativeSessionCommand::Close {
            target: decode_target(target)?,
        },
        Command::Open(value) => AgentNativeSessionCommand::Open {
            target: decode_target(value.target.ok_or_else(invalid)?)?,
            config_options: value.config_options.map(decode_initial).transpose()?,
        },
    })
}

fn encode_target(value: AgentNativeSessionTarget) -> pb::AgentNativeSessionTarget {
    use pb::agent_native_session_target::Target;
    pb::AgentNativeSessionTarget {
        target: Some(match value {
            AgentNativeSessionTarget::Current => Target::Current(pb::Empty {}),
            AgentNativeSessionTarget::ListEntry {
                session_id,
                page_cursor,
                archived,
            } => Target::ListEntry(pb::AgentNativeListEntryTarget {
                session_id,
                page_cursor,
                archived: archived.map(encode_archive),
            }),
        }),
    }
}

fn decode_target(value: pb::AgentNativeSessionTarget) -> TalosResult<AgentNativeSessionTarget> {
    use pb::agent_native_session_target::Target;
    Ok(match value.target.ok_or_else(invalid)? {
        Target::Current(_) => AgentNativeSessionTarget::Current,
        Target::ListEntry(value) => AgentNativeSessionTarget::ListEntry {
            session_id: value.session_id,
            page_cursor: value.page_cursor,
            archived: value.archived.map(decode_archive).transpose()?,
        },
    })
}

fn encode_archive(value: AgentNativeArchiveFilter) -> i32 {
    (match value {
        AgentNativeArchiveFilter::Exclude => pb::AgentNativeArchiveFilter::Exclude,
        AgentNativeArchiveFilter::Include => pb::AgentNativeArchiveFilter::Include,
        AgentNativeArchiveFilter::Only => pb::AgentNativeArchiveFilter::Only,
    }) as i32
}

fn decode_archive(value: i32) -> TalosResult<AgentNativeArchiveFilter> {
    Ok(
        match pb::AgentNativeArchiveFilter::try_from(value).map_err(|_| invalid())? {
            pb::AgentNativeArchiveFilter::Exclude => AgentNativeArchiveFilter::Exclude,
            pb::AgentNativeArchiveFilter::Include => AgentNativeArchiveFilter::Include,
            pb::AgentNativeArchiveFilter::Only => AgentNativeArchiveFilter::Only,
            pb::AgentNativeArchiveFilter::Unspecified => return Err(invalid()),
        },
    )
}

fn encode_initial(
    options: Vec<AgentNativeInitialConfigOption>,
) -> pb::AgentNativeInitialConfigOptions {
    pb::AgentNativeInitialConfigOptions {
        options: options
            .into_iter()
            .map(|option| pb::AgentNativeInitialConfigOption {
                config_id: option.config_id,
                value: Some(encode_value(option.value)),
            })
            .collect(),
    }
}

fn decode_initial(
    value: pb::AgentNativeInitialConfigOptions,
) -> TalosResult<Vec<AgentNativeInitialConfigOption>> {
    value
        .options
        .into_iter()
        .map(|option| {
            Ok(AgentNativeInitialConfigOption {
                config_id: option.config_id,
                value: decode_value(option.value.ok_or_else(invalid)?)?,
            })
        })
        .collect()
}

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Native session management payload is invalid.",
    )
}

#[cfg(test)]
#[path = "native_session_pb/tests.rs"]
mod tests;
