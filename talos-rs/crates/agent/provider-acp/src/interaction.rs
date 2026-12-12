use agent_client_protocol::v2::schema;
use talos_types::{
    ExternalPermissionOption, ExternalPermissionOptionKind, ExternalPermissionParams,
    ExternalPermissionResponse, ExternalPermissionSubject,
};

/// Native Session identity and responder stay in the Provider, outside the user action.
pub(crate) fn request_params(
    request: &schema::RequestPermissionRequest,
) -> ExternalPermissionParams {
    ExternalPermissionParams {
        title: request.title.clone(),
        description: request.description.clone(),
        subject: request.subject.as_ref().and_then(subject).map(Box::new),
        options: request
            .options
            .iter()
            .map(|option| ExternalPermissionOption {
                id: option.option_id.to_string(),
                label: option.name.clone(),
                kind: match option.kind {
                    schema::PermissionOptionKind::AllowOnce => {
                        ExternalPermissionOptionKind::AllowOnce
                    }
                    schema::PermissionOptionKind::AllowAlways => {
                        ExternalPermissionOptionKind::AllowAlways
                    }
                    schema::PermissionOptionKind::RejectOnce => {
                        ExternalPermissionOptionKind::RejectOnce
                    }
                    schema::PermissionOptionKind::RejectAlways => {
                        ExternalPermissionOptionKind::RejectAlways
                    }
                    _ => ExternalPermissionOptionKind::Unknown,
                },
            })
            .collect(),
    }
}

/// Convert the response already validated by canonical action admission.
pub(crate) fn response_outcome(
    response: ExternalPermissionResponse,
) -> schema::RequestPermissionResponse {
    schema::RequestPermissionResponse::new(match response {
        ExternalPermissionResponse::SelectedOption { option_id } => {
            schema::RequestPermissionOutcome::Selected(schema::SelectedPermissionOutcome::new(
                option_id,
            ))
        }
        ExternalPermissionResponse::Cancelled => {
            schema::RequestPermissionOutcome::Cancelled(schema::CancelledPermissionOutcome::new())
        }
    })
}

fn subject(subject: &schema::RequestPermissionSubject) -> Option<ExternalPermissionSubject> {
    Some(match subject {
        schema::RequestPermissionSubject::ToolCall(subject) => {
            ExternalPermissionSubject::ToolCall {
                call_id: subject.tool_call.tool_call_id.to_string(),
                title: subject.tool_call.title.value().cloned(),
            }
        }
        schema::RequestPermissionSubject::Command(subject) => ExternalPermissionSubject::Command {
            command: subject.command.clone(),
            cwd: subject.cwd.0.display().to_string(),
            tool_call_id: subject.tool_call_id.as_ref().map(ToString::to_string),
            terminal_id: subject.terminal_id.as_ref().map(ToString::to_string),
        },
        schema::RequestPermissionSubject::Other(subject) => ExternalPermissionSubject::Other {
            kind: subject.type_.clone(),
        },
        _ => return None,
    })
}

/// Match an admitted canonical reply to this exact native permission request.
pub(crate) fn permission_response(
    request: &schema::RequestPermissionRequest,
    action_id: &str,
    message: &talos_agent_api::AgentMessage,
) -> talos_agent::AgentResult<schema::RequestPermissionResponse> {
    use talos_agent_api::AgentMessageBlockContent;
    use talos_error::{ErrorCode, TalosError};
    use talos_types::{AgentUserContent, UserActionParams, UserActionResponse};

    let [block] = message.blocks.as_slice() else {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP permission reply requires one response block",
        ));
    };
    let AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
        action_id: reply_id,
        response,
    }) = &block.content
    else {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP permission reply requires a typed user action response",
        ));
    };
    if reply_id != action_id {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "ACP permission reply targets another pending action",
        ));
    }
    let params = UserActionParams::ExternalPermission(request_params(request));
    params.validate_response(response)?;
    let UserActionResponse::ExternalPermission(response) = response else {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP permission reply has an incompatible response type",
        ));
    };
    Ok(response_outcome(response.clone()))
}

#[cfg(test)]
#[path = "interaction_tests.rs"]
mod tests;
