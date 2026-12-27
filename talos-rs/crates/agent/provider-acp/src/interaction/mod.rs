pub(crate) mod form;

use agent_client_protocol::v2::{schema, Responder};
use agent_client_protocol::Error;
use talos_agent::AgentResult;
use talos_agent_api::AgentMessage;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    ExternalPermissionOption, ExternalPermissionOptionKind, ExternalPermissionParams,
    ExternalPermissionResponse, ExternalPermissionSubject, UserActionParams, UserActionResponse,
};

pub(crate) use form::{FormInteraction, FormResponder};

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
    let response = action_response(action_id, message)?;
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

pub(crate) fn action_response<'a>(
    action_id: &str,
    message: &'a AgentMessage,
) -> AgentResult<&'a UserActionResponse> {
    use talos_agent_api::AgentMessageBlockContent;
    use talos_types::AgentUserContent;

    let [block] = message.blocks.as_slice() else {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP reply requires one response block",
        ));
    };
    let AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
        action_id: reply_id,
        response,
    }) = &block.content
    else {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP reply requires a typed user action response",
        ));
    };
    if reply_id != action_id {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "ACP reply targets another pending action",
        ));
    }
    Ok(response)
}

pub(crate) enum PermissionResponder {
    V2(Responder<schema::RequestPermissionResponse>),
    V1(
        agent_client_protocol::v1::Responder<
            agent_client_protocol::v1::schema::RequestPermissionResponse,
        >,
    ),
}

impl PermissionResponder {
    pub(crate) fn id(&self) -> String {
        match self {
            Self::V2(r) => r.id().to_string(),
            Self::V1(r) => r.id().to_string(),
        }
    }

    fn respond(self, reply: schema::RequestPermissionResponse) -> Result<(), Error> {
        use agent_client_protocol::v1::schema as v1;
        match self {
            Self::V2(r) => r.respond(reply),
            Self::V1(r) => {
                let outcome = match reply.outcome {
                    schema::RequestPermissionOutcome::Selected(s) => {
                        v1::RequestPermissionOutcome::Selected(v1::SelectedPermissionOutcome::new(
                            s.option_id.0,
                        ))
                    }
                    _ => v1::RequestPermissionOutcome::Cancelled,
                };
                r.respond(v1::RequestPermissionResponse::new(outcome))
            }
        }
    }
}

pub(crate) enum Interaction {
    Permission {
        request: Box<schema::RequestPermissionRequest>,
        responder: PermissionResponder,
    },
    Form {
        interaction: Box<FormInteraction>,
        call_id: Option<String>,
        responder: FormResponder,
    },
}

impl Interaction {
    pub(crate) fn cancelled(&self) -> bool {
        match self {
            Self::Permission { responder, .. } => match responder {
                PermissionResponder::V2(r) => r.cancellation().is_cancelled(),
                PermissionResponder::V1(r) => r.cancellation().is_cancelled(),
            },
            Self::Form { responder, .. } => responder.is_cancelled(),
        }
    }

    pub(crate) fn cancel(self) -> Result<(), Error> {
        match self {
            Self::Permission { responder, .. } => {
                responder.respond(response_outcome(ExternalPermissionResponse::Cancelled))
            }
            Self::Form { responder, .. } => responder.respond(
                schema::CreateElicitationResponse::new(schema::ElicitationAction::Cancel),
            ),
        }
    }

    /// Deny an execution permission request immediately without surfacing it.
    pub(crate) fn deny_permission(self) -> Result<(), Error> {
        match self {
            Self::Permission { request, responder } => {
                let outcome = request
                    .options
                    .iter()
                    .find(|option| {
                        matches!(
                            option.kind,
                            schema::PermissionOptionKind::RejectOnce
                                | schema::PermissionOptionKind::RejectAlways
                        )
                    })
                    .map(|option| ExternalPermissionResponse::SelectedOption {
                        option_id: option.option_id.to_string(),
                    })
                    .unwrap_or(ExternalPermissionResponse::Cancelled);
                responder.respond(response_outcome(outcome))
            }
            Self::Form { .. } => self.cancel(),
        }
    }

    pub(crate) fn response(
        &self,
        action_id: &str,
        message: &AgentMessage,
    ) -> AgentResult<schema::ClientResponse> {
        match self {
            Self::Permission { request, .. } => {
                Ok(schema::ClientResponse::RequestPermissionResponse(Box::new(
                    permission_response(request, action_id, message)?,
                )))
            }
            Self::Form { interaction, .. } => {
                let response = action_response(action_id, message)?;
                Ok(schema::ClientResponse::CreateElicitationResponse(Box::new(
                    interaction.build_response(response)?,
                )))
            }
        }
    }

    pub(crate) fn respond(self, response: schema::ClientResponse) -> Result<(), Error> {
        match (self, response) {
            (
                Self::Permission { responder, .. },
                schema::ClientResponse::RequestPermissionResponse(reply),
            ) => responder.respond(*reply),
            (
                Self::Form { responder, .. },
                schema::ClientResponse::CreateElicitationResponse(reply),
            ) => responder.respond(*reply),
            _ => Err(Error::internal_error().data("Mismatched ACP interaction response")),
        }
    }
}

#[cfg(test)]
#[path = "../interaction_tests.rs"]
mod tests;
