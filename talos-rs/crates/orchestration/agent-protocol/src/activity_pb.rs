//! Typed Session activity transport; terminal output is the only opaque byte field.

use agent_pb as pb;
use prost::Message;
use talos_agent_api::{
    AgentActivityScope, AgentActivityTarget, AgentBackgroundWork, AgentForegroundState,
    AgentSessionActivity, AgentSessionActivityCursor, AgentSessionActivityEvent, AgentSessionChild,
    AgentSessionTerminal, AgentSessionTool, AgentSessionToolStatus, AgentTerminalExitStatus,
    AgentTerminalSize,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::activity_message_pb::{decode_message, encode_message};
use crate::harness_pb;

pub fn encode_target(value: AgentActivityTarget) -> pb::AgentActivityTarget {
    use pb::agent_activity_target::Entity;
    let (entity, scope) = match value {
        AgentActivityTarget::Foreground => (Entity::Foreground(pb::Empty {}), None),
        AgentActivityTarget::ToolCall {
            scope,
            tool_call_id,
        } => (Entity::ToolCallId(tool_call_id), Some(encode_scope(scope))),
        AgentActivityTarget::Terminal { scope, terminal_id } => {
            (Entity::TerminalId(terminal_id), Some(encode_scope(scope)))
        }
        AgentActivityTarget::Child { session_id } => (Entity::ChildSessionId(session_id), None),
    };
    pb::AgentActivityTarget {
        entity: Some(entity),
        scope,
    }
}

pub fn decode_target(value: pb::AgentActivityTarget) -> TalosResult<AgentActivityTarget> {
    use pb::agent_activity_target::Entity;
    Ok(match value.entity.ok_or_else(invalid)? {
        Entity::Foreground(_) if value.scope.is_none() => AgentActivityTarget::Foreground,
        Entity::ToolCallId(tool_call_id) if !tool_call_id.trim().is_empty() => {
            AgentActivityTarget::ToolCall {
                scope: decode_scope(value.scope.ok_or_else(invalid)?)?,
                tool_call_id,
            }
        }
        Entity::TerminalId(terminal_id) if !terminal_id.trim().is_empty() => {
            AgentActivityTarget::Terminal {
                scope: decode_scope(value.scope.ok_or_else(invalid)?)?,
                terminal_id,
            }
        }
        Entity::ChildSessionId(session_id)
            if !session_id.trim().is_empty() && value.scope.is_none() =>
        {
            AgentActivityTarget::Child { session_id }
        }
        _ => return Err(invalid()),
    })
}

fn encode_scope(scope: AgentActivityScope) -> pb::AgentActivityScope {
    use pb::agent_activity_scope::Owner;
    pb::AgentActivityScope {
        owner: Some(match scope {
            AgentActivityScope::Root => Owner::Root(pb::Empty {}),
            AgentActivityScope::Child { session_id } => Owner::ChildSessionId(session_id),
        }),
    }
}

fn decode_scope(scope: pb::AgentActivityScope) -> TalosResult<AgentActivityScope> {
    use pb::agent_activity_scope::Owner;
    match scope.owner.ok_or_else(invalid)? {
        Owner::Root(_) => Ok(AgentActivityScope::Root),
        Owner::ChildSessionId(session_id) if !session_id.trim().is_empty() => {
            Ok(AgentActivityScope::Child { session_id })
        }
        _ => Err(invalid()),
    }
}

pub fn encode_event(
    value: AgentSessionActivityEvent,
) -> TalosResult<pb::AgentSessionActivityEvent> {
    value.activity.validate()?;
    validate_cursor(&value.cursor)?;
    let activity = value.activity;
    let event = pb::AgentSessionActivityEvent {
        cursor: Some(pb::AgentSessionActivityCursor {
            session_id: value.cursor.session_id,
            generation: value.cursor.generation,
            offset: value.cursor.offset,
        }),
        occurred_at: value.occurred_at,
        activity: Some(pb::AgentSessionActivity {
            messages_truncated: activity.messages_truncated,
            foreground: encode_foreground(activity.foreground),
            presentation: Some(crate::activity_presentation_pb::encode(
                activity.presentation,
            )?),
            connection: crate::activity_presentation_pb::encode_connection(activity.connection),
            background: activity.background.map(encode_background_snapshot),
            tools: activity
                .tools
                .into_iter()
                .map(encode_tool)
                .collect::<TalosResult<_>>()?,
            terminals: activity
                .terminals
                .into_iter()
                .map(encode_terminal)
                .collect(),
            children: activity
                .children
                .into_iter()
                .map(encode_child)
                .collect::<TalosResult<_>>()?,
            messages: activity
                .messages
                .into_iter()
                .map(encode_message)
                .collect::<TalosResult<_>>()?,
            pending_actions: activity
                .pending_actions
                .into_iter()
                .map(harness_pb::encode_action)
                .collect(),
        }),
    };
    validate_size(&event)?;
    Ok(event)
}

pub fn decode_event(
    value: pb::AgentSessionActivityEvent,
) -> TalosResult<AgentSessionActivityEvent> {
    validate_size(&value)?;
    let cursor = value.cursor.ok_or_else(invalid)?;
    let cursor = AgentSessionActivityCursor {
        session_id: cursor.session_id,
        generation: cursor.generation,
        offset: cursor.offset,
    };
    validate_cursor(&cursor)?;
    let activity = value.activity.ok_or_else(invalid)?;
    let activity = AgentSessionActivity {
        messages_truncated: activity.messages_truncated,
        foreground: decode_foreground(activity.foreground)?,
        presentation: crate::activity_presentation_pb::decode(
            activity.presentation.ok_or_else(invalid)?,
        )?,
        connection: crate::activity_presentation_pb::decode_connection(activity.connection)?,
        background: activity
            .background
            .map(decode_background_snapshot)
            .transpose()?,
        tools: activity
            .tools
            .into_iter()
            .map(decode_tool)
            .collect::<TalosResult<_>>()?,
        terminals: activity
            .terminals
            .into_iter()
            .map(decode_terminal)
            .collect(),
        children: activity
            .children
            .into_iter()
            .map(decode_child)
            .collect::<TalosResult<_>>()?,
        messages: activity
            .messages
            .into_iter()
            .map(decode_message)
            .collect::<TalosResult<_>>()?,
        pending_actions: activity
            .pending_actions
            .into_iter()
            .map(harness_pb::decode_action)
            .collect::<TalosResult<_>>()?,
    };
    activity.validate()?;
    Ok(AgentSessionActivityEvent {
        cursor,
        occurred_at: value.occurred_at,
        activity,
    })
}

fn encode_tool(tool: AgentSessionTool) -> TalosResult<pb::AgentSessionTool> {
    Ok(pb::AgentSessionTool {
        tool_call_id: tool.tool_call_id,
        title: tool.title,
        status: encode_tool_status(tool.status),
        cancellable: tool.cancellable,
        references: tool.references.into_iter().map(encode_reference).collect(),
        locations: tool
            .locations
            .into_iter()
            .map(|location| pb::AgentToolLocation {
                path: location.path,
                line: location.line,
            })
            .collect(),
        arguments: tool.arguments.map(encode_arguments).transpose()?,
        result: tool
            .result
            .map(harness_pb::encode_tool_result)
            .transpose()?,
    })
}

fn decode_tool(tool: pb::AgentSessionTool) -> TalosResult<AgentSessionTool> {
    Ok(AgentSessionTool {
        tool_call_id: tool.tool_call_id,
        title: tool.title,
        status: decode_tool_status(tool.status)?,
        cancellable: tool.cancellable,
        references: tool
            .references
            .into_iter()
            .map(decode_reference)
            .collect::<TalosResult<_>>()?,
        locations: tool
            .locations
            .into_iter()
            .map(|location| talos_agent_api::AgentToolLocation {
                path: location.path,
                line: location.line,
            })
            .collect(),
        arguments: tool.arguments.map(decode_arguments).transpose()?,
        result: tool
            .result
            .map(harness_pb::decode_tool_result)
            .transpose()?,
    })
}

fn encode_reference(value: talos_agent_api::AgentToolReference) -> pb::AgentToolReference {
    use pb::agent_tool_reference::Entity;
    pb::AgentToolReference {
        entity: Some(match value {
            talos_agent_api::AgentToolReference::Terminal { terminal_id } => {
                Entity::TerminalId(terminal_id)
            }
            talos_agent_api::AgentToolReference::Child { session_id } => {
                Entity::ChildSessionId(session_id)
            }
        }),
    }
}
fn decode_reference(
    value: pb::AgentToolReference,
) -> TalosResult<talos_agent_api::AgentToolReference> {
    use pb::agent_tool_reference::Entity;
    Ok(match value.entity.ok_or_else(invalid)? {
        Entity::TerminalId(terminal_id) => {
            talos_agent_api::AgentToolReference::Terminal { terminal_id }
        }
        Entity::ChildSessionId(session_id) => {
            talos_agent_api::AgentToolReference::Child { session_id }
        }
    })
}

fn encode_terminal(terminal: AgentSessionTerminal) -> pb::AgentSessionTerminal {
    pb::AgentSessionTerminal {
        terminal_id: terminal.terminal_id,
        command: terminal.command,
        cwd: terminal.cwd,
        output: terminal.output,
        output_truncated: terminal.output_truncated,
        exit_status: terminal
            .exit_status
            .map(|exit| pb::AgentTerminalExitStatus {
                exit_code: exit.exit_code,
                signal: exit.signal,
            }),
        size: terminal.size.map(|size| pb::AgentTerminalSize {
            columns: size.columns,
            rows: size.rows,
        }),
        cancellable: terminal.cancellable,
    }
}

fn decode_terminal(terminal: pb::AgentSessionTerminal) -> AgentSessionTerminal {
    AgentSessionTerminal {
        terminal_id: terminal.terminal_id,
        command: terminal.command,
        cwd: terminal.cwd,
        output: terminal.output,
        output_truncated: terminal.output_truncated,
        exit_status: terminal.exit_status.map(|exit| AgentTerminalExitStatus {
            exit_code: exit.exit_code,
            signal: exit.signal,
        }),
        size: terminal.size.map(|size| AgentTerminalSize {
            columns: size.columns,
            rows: size.rows,
        }),
        cancellable: terminal.cancellable,
    }
}

fn encode_child(child: AgentSessionChild) -> TalosResult<pb::AgentSessionChild> {
    Ok(pb::AgentSessionChild {
        messages_truncated: child.messages_truncated,
        session_id: child.session_id,
        presentation: Some(crate::activity_presentation_pb::encode(child.presentation)?),
        parent_session_id: child.parent_session_id,
        title: child.title,
        foreground: encode_foreground(child.foreground),
        background_running: child.background_running,
        cancellable: child.cancellable,
        messages: child
            .messages
            .into_iter()
            .map(encode_message)
            .collect::<TalosResult<_>>()?,
        tools: child
            .tools
            .into_iter()
            .map(encode_tool)
            .collect::<TalosResult<_>>()?,
        terminals: child.terminals.into_iter().map(encode_terminal).collect(),
        background: child.background.map(encode_background_snapshot),
    })
}

fn decode_child(child: pb::AgentSessionChild) -> TalosResult<AgentSessionChild> {
    Ok(AgentSessionChild {
        messages_truncated: child.messages_truncated,
        session_id: child.session_id,
        presentation: crate::activity_presentation_pb::decode(
            child.presentation.ok_or_else(invalid)?,
        )?,
        parent_session_id: child.parent_session_id,
        title: child.title,
        foreground: decode_foreground(child.foreground)?,
        background_running: child.background_running,
        cancellable: child.cancellable,
        messages: child
            .messages
            .into_iter()
            .map(decode_message)
            .collect::<TalosResult<_>>()?,
        tools: child
            .tools
            .into_iter()
            .map(decode_tool)
            .collect::<TalosResult<_>>()?,
        terminals: child.terminals.into_iter().map(decode_terminal).collect(),
        background: child
            .background
            .map(decode_background_snapshot)
            .transpose()?,
    })
}

fn encode_arguments(value: talos_types::ToolArguments) -> TalosResult<pb::ToolArguments> {
    Ok(pb::ToolArguments {
        json_utf8: serde_json::to_string(value.as_inner()).map_err(|source| {
            TalosError::internal_with_source("Encode Session activity tool arguments.", source)
        })?,
    })
}

fn decode_arguments(value: pb::ToolArguments) -> TalosResult<talos_types::ToolArguments> {
    serde_json::from_str(&value.json_utf8)
        .map(talos_types::ToolArguments::new)
        .map_err(|source| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "Session activity tool arguments are invalid.",
                source,
            )
        })
}

fn encode_foreground(value: AgentForegroundState) -> i32 {
    match value {
        AgentForegroundState::Running => 1,
        AgentForegroundState::Idle => 2,
        AgentForegroundState::RequiresAction => 3,
        AgentForegroundState::Unknown => 4,
    }
}
fn decode_foreground(value: i32) -> TalosResult<AgentForegroundState> {
    match value {
        1 => Ok(AgentForegroundState::Running),
        2 => Ok(AgentForegroundState::Idle),
        3 => Ok(AgentForegroundState::RequiresAction),
        4 => Ok(AgentForegroundState::Unknown),
        _ => Err(invalid()),
    }
}
fn encode_tool_status(value: AgentSessionToolStatus) -> i32 {
    match value {
        AgentSessionToolStatus::Pending => 1,
        AgentSessionToolStatus::Running => 2,
        AgentSessionToolStatus::Paused => 3,
        AgentSessionToolStatus::Completed => 4,
        AgentSessionToolStatus::Failed => 5,
        AgentSessionToolStatus::Cancelled => 6,
    }
}
fn decode_tool_status(value: i32) -> TalosResult<AgentSessionToolStatus> {
    match value {
        1 => Ok(AgentSessionToolStatus::Pending),
        2 => Ok(AgentSessionToolStatus::Running),
        3 => Ok(AgentSessionToolStatus::Paused),
        4 => Ok(AgentSessionToolStatus::Completed),
        5 => Ok(AgentSessionToolStatus::Failed),
        6 => Ok(AgentSessionToolStatus::Cancelled),
        _ => Err(invalid()),
    }
}
pub(super) fn encode_background_snapshot(
    work: Vec<AgentBackgroundWork>,
) -> pb::AgentBackgroundWorkSnapshot {
    pb::AgentBackgroundWorkSnapshot {
        work: work.into_iter().map(encode_background).collect(),
    }
}
pub(super) fn decode_background_snapshot(
    snapshot: pb::AgentBackgroundWorkSnapshot,
) -> TalosResult<Vec<AgentBackgroundWork>> {
    snapshot.work.into_iter().map(decode_background).collect()
}
fn encode_background(value: AgentBackgroundWork) -> pb::AgentBackgroundWork {
    use pb::agent_background_work::Entity;
    pb::AgentBackgroundWork {
        entity: Some(match value {
            AgentBackgroundWork::ToolCall { tool_call_id } => Entity::ToolCallId(tool_call_id),
            AgentBackgroundWork::Terminal { terminal_id } => Entity::TerminalId(terminal_id),
            AgentBackgroundWork::Child { session_id } => Entity::ChildSessionId(session_id),
            AgentBackgroundWork::Other { kind } => Entity::OtherKind(kind),
        }),
    }
}
fn decode_background(value: pb::AgentBackgroundWork) -> TalosResult<AgentBackgroundWork> {
    use pb::agent_background_work::Entity;
    Ok(match value.entity.ok_or_else(invalid)? {
        Entity::ToolCallId(tool_call_id) => AgentBackgroundWork::ToolCall { tool_call_id },
        Entity::TerminalId(terminal_id) => AgentBackgroundWork::Terminal { terminal_id },
        Entity::ChildSessionId(session_id) => AgentBackgroundWork::Child { session_id },
        Entity::OtherKind(kind) => AgentBackgroundWork::Other { kind },
    })
}
fn validate_cursor(cursor: &AgentSessionActivityCursor) -> TalosResult<()> {
    if cursor.session_id.trim().is_empty() || cursor.offset <= 0 {
        return Err(invalid());
    }
    Ok(())
}
fn validate_size(value: &pb::AgentSessionActivityEvent) -> TalosResult<()> {
    if value.encoded_len() > crate::MAX_EXECUTION_EVENT_BYTES {
        return Err(invalid());
    }
    Ok(())
}
fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Session activity transport is invalid or exceeds its size limit.",
    )
}

#[cfg(test)]
#[path = "activity_pb_tests.rs"]
mod tests;
