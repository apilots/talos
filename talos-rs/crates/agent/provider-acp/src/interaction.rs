use agent_client_protocol::v2::{schema, Responder};
use agent_client_protocol::Error;
use talos_agent::AgentResult;
use talos_agent_api::AgentMessage;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    ExternalPermissionOption, ExternalPermissionOptionKind, ExternalPermissionParams,
    ExternalPermissionResponse, ExternalPermissionSubject,
};
use talos_types::{
    QuestionAnswer, QuestionOption, QuestionParams, UserActionParams, UserActionResponse,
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

fn action_response<'a>(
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
        field: String,
        boolean: bool,
        question: QuestionParams,
        call_id: Option<String>,
        responder: Responder<schema::CreateElicitationResponse>,
    },
}

impl Interaction {
    pub(crate) fn cancelled(&self) -> bool {
        match self {
            Self::Permission { responder, .. } => match responder {
                PermissionResponder::V2(r) => r.cancellation().is_cancelled(),
                PermissionResponder::V1(r) => r.cancellation().is_cancelled(),
            },
            Self::Form { responder, .. } => responder.cancellation().is_cancelled(),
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
            Self::Form {
                question,
                field,
                boolean,
                ..
            } => {
                let response = action_response(action_id, message)?;
                UserActionParams::Question(question.clone()).validate_response(response)?;
                let value = match response {
                    UserActionResponse::Question(QuestionAnswer::SelectedOption { option_id })
                        if *boolean =>
                    {
                        schema::ElicitationContentValue::Boolean(option_id == "true")
                    }
                    UserActionResponse::Question(QuestionAnswer::SelectedOption { option_id }) => {
                        schema::ElicitationContentValue::String(option_id.clone())
                    }
                    UserActionResponse::Question(QuestionAnswer::FreeForm { text })
                        if question.options.is_empty() =>
                    {
                        schema::ElicitationContentValue::String(text.clone())
                    }
                    _ => {
                        return Err(TalosError::new(
                            ErrorCode::InvalidRequest,
                            "ACP choice requires an advertised option",
                        ))
                    }
                };
                let mut accept = schema::ElicitationAcceptAction::new();
                accept
                    .content
                    .get_or_insert_with(Default::default)
                    .insert(field.clone(), value);
                Ok(schema::ClientResponse::CreateElicitationResponse(Box::new(
                    schema::CreateElicitationResponse::new(schema::ElicitationAction::Accept(
                        accept,
                    )),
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

/// Talos questions represent a single text field or a single selection.
/// Reject unsupported constraints before publishing a pending action.
pub(crate) fn question(
    request: &schema::CreateElicitationRequest,
) -> Option<(String, bool, QuestionParams)> {
    let schema::ElicitationMode::Form(form) = &request.mode else {
        return None;
    };
    let schema = &form.requested_schema;
    let (field, property) = schema.properties.first()?;
    if schema.properties.len() != 1
        || field.trim().is_empty()
        || schema.required.iter().flatten().any(|key| key != field)
    {
        return None;
    }
    let option = |value: &str| QuestionOption {
        id: value.into(),
        label: value.into(),
        description: String::new(),
    };
    let (title, description, options, boolean) = match property {
        schema::ElicitationPropertySchema::String(string)
            if string.min_length.is_none()
                && string.max_length.is_none()
                && string.format.is_none() =>
        {
            let options = match (&string.enum_values, &string.one_of) {
                (None, None) => Vec::new(),
                (Some(values), None) if !values.is_empty() => {
                    values.iter().map(|value| option(value)).collect()
                }
                (None, Some(values)) if !values.is_empty() => values
                    .iter()
                    .map(|choice| QuestionOption {
                        id: choice.value.clone(),
                        label: choice.title.clone(),
                        description: choice.description.clone().unwrap_or_default(),
                    })
                    .collect(),
                _ => return None,
            };
            (&string.title, &string.description, options, false)
        }
        schema::ElicitationPropertySchema::Boolean(value) => (
            &value.title,
            &value.description,
            vec![option("true"), option("false")],
            true,
        ),
        _ => return None,
    };
    let mut ids = std::collections::HashSet::new();
    if options.iter().any(|option| {
        option.id.trim().is_empty() || option.label.trim().is_empty() || !ids.insert(&option.id)
    }) {
        return None;
    }
    let question = QuestionParams {
        header: title
            .as_ref()
            .or(schema.title.as_ref())
            .unwrap_or(field)
            .clone(),
        question: [
            Some(request.message.as_str()),
            schema.description.as_deref(),
            description.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n"),
        options,
    };
    Some((field.clone(), boolean, question))
}

#[cfg(test)]
#[path = "interaction_tests.rs"]
mod tests;
