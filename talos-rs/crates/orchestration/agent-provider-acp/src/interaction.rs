use agent_client_protocol::{
    v2::{self, schema::*},
    RequestCancellation,
};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::*;

pub(crate) enum Interaction {
    Permission(crate::permission::Permission),
    Elicitation(
        CreateElicitationRequest,
        v2::Responder<CreateElicitationResponse>,
    ),
}

impl Interaction {
    pub(crate) fn reject(self) -> AgentResult<()> {
        let error = agent_client_protocol::Error::invalid_params();
        match self {
            Self::Permission(permission) => permission.reject(error),
            Self::Elicitation(_, responder) => responder
                .respond_with_error(error)
                .map_err(crate::protocol::protocol_error),
        }
    }

    pub(crate) fn cancellation(&self) -> RequestCancellation {
        match self {
            Self::Permission(permission) => permission.cancellation(),
            Self::Elicitation(_, responder) => responder.cancellation(),
        }
    }

    pub(crate) fn pending(&self, action_id: String) -> AgentResult<PendingUserAction> {
        let Self::Elicitation(request, _) = self else {
            let Self::Permission(permission) = self else {
                unreachable!()
            };
            return Ok(permission.pending(action_id));
        };
        let params = match &request.mode {
            ElicitationMode::Form(form) => {
                let schema = &form.requested_schema;
                if schema.required.as_ref().is_some_and(|required| {
                    required
                        .iter()
                        .any(|name| !schema.properties.contains_key(name))
                }) {
                    return Err(unsupported());
                }
                let fields = schema
                    .properties
                    .iter()
                    .map(|(name, property)| {
                        field(
                            name,
                            property,
                            schema
                                .required
                                .as_ref()
                                .is_some_and(|required| required.contains(name)),
                        )
                    })
                    .collect::<AgentResult<Vec<_>>>()?;
                let params = ExternalFormParams {
                    message: request.message.clone(),
                    title: schema.title.clone(),
                    description: schema.description.clone(),
                    scope: scope(&form.scope, &action_id),
                    fields,
                };
                params.validate_schema()?;
                UserActionParams::ExternalForm(params)
            }
            ElicitationMode::Url(url) => {
                let params = ExternalUrlParams {
                    message: request.message.clone(),
                    url: url.url.clone(),
                    elicitation_id: url.elicitation_id.0.to_string(),
                    scope: scope(&url.scope, &action_id),
                };
                params.validate()?;
                UserActionParams::ExternalUrl(params)
            }
            _ => return Err(unsupported()),
        };
        Ok(PendingUserAction {
            external_scope: Some(Box::new(match &params {
                UserActionParams::ExternalForm(form) => form.scope.clone(),
                UserActionParams::ExternalUrl(url) => url.scope.clone(),
                _ => unreachable!("elicitation has a typed external scope"),
            })),
            action_id: action_id.clone(),
            call_id: action_id,
            item_id: None,
            state: UserActionState::Pending,
            params,
        })
    }

    pub(crate) fn respond(self, response: &UserActionResponse) -> AgentResult<UserActionState> {
        if self.cancellation().is_cancelled() {
            self.cancel()?;
            return Ok(UserActionState::Cancelled);
        }
        let state = response_state(response);
        match (self, response) {
            (Self::Permission(permission), UserActionResponse::ExternalPermission(response)) => {
                permission.respond(response)?;
            }
            (Self::Elicitation(_, responder), UserActionResponse::ExternalForm(response)) => {
                let action = match response {
                    ExternalFormResponse::Accept { content } => {
                        let mut action = ElicitationAcceptAction::new();
                        action.content = Some(
                            content
                                .iter()
                                .map(|(name, value)| Ok((name.clone(), wire_value(value)?)))
                                .collect::<AgentResult<_>>()?,
                        );
                        ElicitationAction::Accept(action)
                    }
                    ExternalFormResponse::Decline => ElicitationAction::Decline,
                    ExternalFormResponse::Cancelled => ElicitationAction::Cancel,
                };
                responder
                    .respond(CreateElicitationResponse::new(action))
                    .map_err(crate::protocol::protocol_error)?;
            }
            (Self::Elicitation(_, responder), UserActionResponse::ExternalUrl(response)) => {
                let action = match response {
                    ExternalUrlResponse::Accept => {
                        ElicitationAction::Accept(ElicitationAcceptAction::new())
                    }
                    ExternalUrlResponse::Decline => ElicitationAction::Decline,
                    ExternalUrlResponse::Cancelled => ElicitationAction::Cancel,
                };
                responder
                    .respond(CreateElicitationResponse::new(action))
                    .map_err(crate::protocol::protocol_error)?;
            }
            _ => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "External interaction response has the wrong type",
                ))
            }
        }
        Ok(state)
    }

    pub(crate) fn cancel(self) -> AgentResult<()> {
        match self {
            Self::Permission(permission) => {
                permission.respond(&ExternalPermissionResponse::Cancelled)
            }
            Self::Elicitation(_, responder) => responder
                .respond(CreateElicitationResponse::new(ElicitationAction::Cancel))
                .map_err(crate::protocol::protocol_error),
        }
    }
}

fn response_state(response: &UserActionResponse) -> UserActionState {
    match response {
        UserActionResponse::ExternalUrl(ExternalUrlResponse::Accept) => {
            UserActionState::ResponseAccepted
        }
        UserActionResponse::ExternalPermission(ExternalPermissionResponse::Cancelled)
        | UserActionResponse::ExternalForm(ExternalFormResponse::Cancelled)
        | UserActionResponse::ExternalUrl(ExternalUrlResponse::Cancelled) => {
            UserActionState::Cancelled
        }
        _ => UserActionState::Resolved,
    }
}

fn scope(scope: &ElicitationScope, operation_id: &str) -> ExternalInteractionScope {
    match scope {
        ElicitationScope::Session(scope) => ExternalInteractionScope::Session {
            session_id: scope.session_id.0.to_string(),
            tool_call_id: scope.tool_call_id.as_ref().map(|id| id.0.to_string()),
        },
        _ => ExternalInteractionScope::Operation {
            operation_id: operation_id.to_owned(),
        },
    }
}

fn wire_value(value: &ExternalFormValue) -> AgentResult<ElicitationContentValue> {
    Ok(match value {
        ExternalFormValue::String(value) => ElicitationContentValue::String(value.clone()),
        ExternalFormValue::Integer(value) => ElicitationContentValue::Integer(*value),
        ExternalFormValue::Number(value) => {
            ElicitationContentValue::Number(value.as_f64().ok_or_else(unsupported)?)
        }
        ExternalFormValue::Boolean(value) => ElicitationContentValue::Boolean(*value),
        ExternalFormValue::MultiSelect(value) => {
            ElicitationContentValue::StringArray(value.clone())
        }
    })
}

fn field(
    name: &str,
    property: &ElicitationPropertySchema,
    required: bool,
) -> AgentResult<ExternalFormField> {
    let (title, description, kind) = match property {
        ElicitationPropertySchema::String(property) => (
            property.title.clone(),
            property.description.clone(),
            ExternalFormFieldKind::String {
                default: property.default.clone(),
                min_length: property.min_length,
                max_length: property.max_length,
                format: property.format.as_ref().and_then(|format| match format {
                    StringFormat::Email => Some(ExternalStringFormat::Email),
                    StringFormat::Uri => Some(ExternalStringFormat::Uri),
                    StringFormat::Date => Some(ExternalStringFormat::Date),
                    StringFormat::DateTime => Some(ExternalStringFormat::DateTime),
                    _ => None,
                }),
                enum_values: property.enum_values.clone(),
                one_of: property
                    .one_of
                    .as_ref()
                    .map(|values| values.iter().map(choice).collect()),
            },
        ),
        ElicitationPropertySchema::Number(property) => (
            property.title.clone(),
            property.description.clone(),
            ExternalFormFieldKind::Number {
                default: number(property.default)?,
                minimum: number(property.minimum)?,
                maximum: number(property.maximum)?,
            },
        ),
        ElicitationPropertySchema::Integer(property) => (
            property.title.clone(),
            property.description.clone(),
            ExternalFormFieldKind::Integer {
                default: property.default,
                minimum: property.minimum,
                maximum: property.maximum,
            },
        ),
        ElicitationPropertySchema::Boolean(property) => (
            property.title.clone(),
            property.description.clone(),
            ExternalFormFieldKind::Boolean {
                default: property.default,
            },
        ),
        ElicitationPropertySchema::Array(property) => {
            let options = match &property.items {
                MultiSelectItems::String(items) => items
                    .values
                    .iter()
                    .map(|value| ExternalFormChoice {
                        value: value.clone(),
                        title: None,
                        description: None,
                    })
                    .collect(),
                MultiSelectItems::Titled(items) => items.options.iter().map(choice).collect(),
                _ => return Err(unsupported()),
            };
            (
                property.title.clone(),
                property.description.clone(),
                ExternalFormFieldKind::MultiSelect {
                    default: property.default.clone(),
                    min_items: property.min_items,
                    max_items: property.max_items,
                    options,
                },
            )
        }
        _ => return Err(unsupported()),
    };
    Ok(ExternalFormField {
        name: name.to_owned(),
        title,
        description,
        required,
        kind,
    })
}
fn choice(option: &EnumOption) -> ExternalFormChoice {
    ExternalFormChoice {
        value: option.value.clone(),
        title: Some(option.title.clone()),
        description: option.description.clone(),
    }
}
fn number(value: Option<f64>) -> AgentResult<Option<serde_json::Number>> {
    value
        .map(|value| serde_json::Number::from_f64(value).ok_or_else(unsupported))
        .transpose()
}
fn unsupported() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "The external Agent requested an unsupported form schema or value",
    )
}
