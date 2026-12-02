use super::*;
use config::{decode_available, decode_option, encode_available, encode_option};

pub fn encode_result(value: AgentNativeSessionResult) -> pb::AgentNativeSessionResult {
    use pb::agent_native_session_result::Value;
    pb::AgentNativeSessionResult {
        value: Some(match value {
            AgentNativeSessionResult::Capabilities { capabilities: c } => {
                Value::Capabilities(pb::AgentNativeSessionCapabilities {
                    new: c.new,
                    list: c.list,
                    status: c.status,
                    options: c.options,
                    set_config: c.set_config,
                    set_title: c.set_title,
                    fork: c.fork,
                    archive: c.archive,
                    delete: c.delete,
                    close: c.close,
                    open: c.open,
                    providers: c.providers,
                    cursors: c.cursors,
                    auth_status: c.auth_status,
                })
            }
            AgentNativeSessionResult::List { data, next_cursor } => {
                Value::List(pb::AgentNativeSessionListResult {
                    data: data
                        .into_iter()
                        .map(|info| pb::AgentNativeSessionInfo {
                            session_id: info.session_id,
                            cwd: info.cwd,
                            additional_directories: info.additional_directories,
                            title: info.title,
                            updated_at: info.updated_at,
                            archived: info.archived,
                        })
                        .collect(),
                    next_cursor,
                })
            }
            AgentNativeSessionResult::Status { status, state } => {
                Value::Status(pb::AgentNativeSessionStatusResult {
                    status: Some(state::encode_status(status)),
                    state: state.map(state::encode_state),
                })
            }
            AgentNativeSessionResult::Options {
                config_options,
                available_commands,
            } => Value::Options(pb::AgentNativeSessionOptionsResult {
                config_options: config_options.into_iter().map(encode_option).collect(),
                available_commands: available_commands
                    .into_iter()
                    .map(encode_available)
                    .collect(),
            }),
            AgentNativeSessionResult::Fork {
                session_id,
                config_options,
                available_commands,
            } => Value::Fork(pb::AgentNativeSessionOpenedResult {
                session_id,
                config_options: config_options.into_iter().map(encode_option).collect(),
                available_commands: available_commands
                    .into_iter()
                    .map(encode_available)
                    .collect(),
            }),
            AgentNativeSessionResult::Opened {
                session_id,
                config_options,
                available_commands,
            } => Value::Opened(pb::AgentNativeSessionOpenedResult {
                session_id,
                config_options: config_options.into_iter().map(encode_option).collect(),
                available_commands: available_commands
                    .into_iter()
                    .map(encode_available)
                    .collect(),
            }),
            AgentNativeSessionResult::Configured { config_options } => {
                Value::Configured(pb::AgentNativeSessionConfiguredResult {
                    config_options: config_options.into_iter().map(encode_option).collect(),
                })
            }
            AgentNativeSessionResult::Title { title } => Value::Title(title),
            AgentNativeSessionResult::Archived { archived } => Value::Archived(archived),
            AgentNativeSessionResult::Deleted => Value::Deleted(pb::Empty {}),
            AgentNativeSessionResult::Closed => Value::Closed(pb::Empty {}),
            AgentNativeSessionResult::Providers { providers } => {
                Value::Providers(pb::AgentNativeProvidersResult {
                    providers: providers
                        .into_iter()
                        .map(provider::encode_provider)
                        .collect(),
                })
            }
            AgentNativeSessionResult::ProviderConfigured => Value::ProviderConfigured(pb::Empty {}),
            AgentNativeSessionResult::ProviderDisabled => Value::ProviderDisabled(pb::Empty {}),
            AgentNativeSessionResult::Cursors { cursors } => {
                Value::Cursors(pb::AgentNativeCursorsResult {
                    cursors: cursors.into_iter().map(provider::encode_cursor).collect(),
                })
            }
            AgentNativeSessionResult::AuthStatus { state, accounts } => {
                Value::AuthStatus(provider::encode_auth(state, accounts))
            }
        }),
    }
}

pub fn decode_result(value: pb::AgentNativeSessionResult) -> TalosResult<AgentNativeSessionResult> {
    use pb::agent_native_session_result::Value;
    Ok(match value.value.ok_or_else(invalid)? {
        Value::Capabilities(c) => AgentNativeSessionResult::Capabilities {
            capabilities: AgentNativeSessionCapabilities {
                new: c.new,
                list: c.list,
                status: c.status,
                options: c.options,
                set_config: c.set_config,
                set_title: c.set_title,
                fork: c.fork,
                archive: c.archive,
                delete: c.delete,
                close: c.close,
                open: c.open,
                providers: c.providers,
                cursors: c.cursors,
                auth_status: c.auth_status,
            },
        },
        Value::List(value) => AgentNativeSessionResult::List {
            data: value
                .data
                .into_iter()
                .map(|info| AgentNativeSessionInfo {
                    session_id: info.session_id,
                    cwd: info.cwd,
                    additional_directories: info.additional_directories,
                    title: info.title,
                    updated_at: info.updated_at,
                    archived: info.archived,
                })
                .collect(),
            next_cursor: value.next_cursor,
        },
        Value::Status(value) => AgentNativeSessionResult::Status {
            status: state::decode_status(value.status.ok_or_else(invalid)?)?,
            state: value.state.map(state::decode_state).transpose()?,
        },
        Value::Options(value) => AgentNativeSessionResult::Options {
            config_options: value
                .config_options
                .into_iter()
                .map(decode_option)
                .collect::<TalosResult<_>>()?,
            available_commands: value
                .available_commands
                .into_iter()
                .map(decode_available)
                .collect::<TalosResult<_>>()?,
        },
        Value::Fork(value) => AgentNativeSessionResult::Fork {
            session_id: value.session_id,
            config_options: value
                .config_options
                .into_iter()
                .map(decode_option)
                .collect::<TalosResult<_>>()?,
            available_commands: value
                .available_commands
                .into_iter()
                .map(decode_available)
                .collect::<TalosResult<_>>()?,
        },
        Value::Opened(value) => AgentNativeSessionResult::Opened {
            session_id: value.session_id,
            config_options: value
                .config_options
                .into_iter()
                .map(decode_option)
                .collect::<TalosResult<_>>()?,
            available_commands: value
                .available_commands
                .into_iter()
                .map(decode_available)
                .collect::<TalosResult<_>>()?,
        },
        Value::Configured(value) => AgentNativeSessionResult::Configured {
            config_options: value
                .config_options
                .into_iter()
                .map(decode_option)
                .collect::<TalosResult<_>>()?,
        },
        Value::Title(title) => AgentNativeSessionResult::Title { title },
        Value::Archived(archived) => AgentNativeSessionResult::Archived { archived },
        Value::Deleted(_) => AgentNativeSessionResult::Deleted,
        Value::Closed(_) => AgentNativeSessionResult::Closed,
        Value::Providers(value) => AgentNativeSessionResult::Providers {
            providers: value
                .providers
                .into_iter()
                .map(provider::decode_provider)
                .collect::<TalosResult<_>>()?,
        },
        Value::ProviderConfigured(_) => AgentNativeSessionResult::ProviderConfigured,
        Value::ProviderDisabled(_) => AgentNativeSessionResult::ProviderDisabled,
        Value::Cursors(value) => AgentNativeSessionResult::Cursors {
            cursors: value
                .cursors
                .into_iter()
                .map(provider::decode_cursor)
                .collect::<TalosResult<_>>()?,
        },
        Value::AuthStatus(value) => provider::decode_auth(value)?,
    })
}
