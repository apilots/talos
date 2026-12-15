//! ACP V1 and V2 elicitation form mapping onto Talos `Question` (Stage 1A) and `Form` (Stage 1B).

#[path = "question.rs"]
mod question;
#[path = "v1_form.rs"]
mod v1_form;

use agent_client_protocol::v1::{self, schema as api};
use agent_client_protocol::v2::{schema, Responder};
use agent_client_protocol::Error;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    QuestionParams, UserActionParams, UserActionResponse, UserFormField, UserFormFieldKind,
    UserFormNumber, UserFormOption, UserFormParams, UserFormResponse, UserFormTextFormat,
    UserFormValue,
};

pub(crate) enum FormResponder {
    V2(Responder<schema::CreateElicitationResponse>),
    V1(v1::Responder<api::CreateElicitationResponse>),
}

impl FormResponder {
    pub(crate) fn id(&self) -> String {
        match self {
            Self::V2(r) => r.id().to_string(),
            Self::V1(r) => r.id().to_string(),
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        match self {
            Self::V2(r) => r.cancellation().is_cancelled(),
            Self::V1(r) => r.cancellation().is_cancelled(),
        }
    }

    pub(crate) fn respond(self, reply: schema::CreateElicitationResponse) -> Result<(), Error> {
        match self {
            Self::V2(r) => r.respond(reply),
            Self::V1(r) => r.respond(v1_form::v1_response(reply)?),
        }
    }
}

#[derive(Debug)]
pub(crate) enum FormInteraction {
    Question {
        field: String,
        custom_field: Option<String>,
        boolean: bool,
        params: QuestionParams,
    },
    Form {
        params: UserFormParams,
    },
}

impl FormInteraction {
    pub(crate) fn action_params(&self) -> UserActionParams {
        match self {
            Self::Question { params, .. } => UserActionParams::Question(params.clone()),
            Self::Form { params } => UserActionParams::Form(params.clone()),
        }
    }

    pub(crate) fn build_response(
        &self,
        response: &UserActionResponse,
    ) -> AgentResult<schema::CreateElicitationResponse> {
        match self {
            Self::Question {
                field,
                custom_field,
                boolean,
                params,
            } => question::build_question_response(
                field,
                custom_field.as_deref(),
                *boolean,
                params,
                response,
            ),
            Self::Form { params } => {
                UserActionParams::Form(params.clone()).validate_response(response)?;
                let UserActionResponse::Form(form_response) = response else {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "ACP form reply has an incompatible response type",
                    ));
                };
                let action = match form_response {
                    UserFormResponse::Cancelled => schema::ElicitationAction::Cancel,
                    UserFormResponse::Submitted { values } => {
                        let mut accept = schema::ElicitationAcceptAction::new();
                        let content = accept.content.get_or_insert_with(Default::default);
                        for (key, value) in values {
                            let field = params
                                .fields
                                .iter()
                                .find(|field| &field.name == key)
                                .ok_or_else(|| {
                                    TalosError::new(
                                        ErrorCode::InvalidRequest,
                                        format!("form response contains unknown field `{key}`"),
                                    )
                                })?;
                            content.insert(key.clone(), encode_form_value(field, value)?);
                        }
                        schema::ElicitationAction::Accept(accept)
                    }
                };
                Ok(schema::CreateElicitationResponse::new(action))
            }
        }
    }
}

pub(crate) fn from_v2(
    request: &schema::CreateElicitationRequest,
) -> Result<FormInteraction, Error> {
    let schema::ElicitationMode::Form(form) = &request.mode else {
        return Err(Error::invalid_params().data("Only form ACP elicitations are supported"));
    };
    parse_form_mode(&request.message, &form.requested_schema)
}

pub(crate) fn from_v1(request: &api::CreateElicitationRequest) -> Result<FormInteraction, Error> {
    let api::ElicitationMode::Form(form) = &request.mode else {
        return Err(Error::invalid_params().data("Only form ACP elicitations are supported"));
    };
    let converted = v1_form::convert_v1_schema(&form.requested_schema)?;
    parse_form_mode(&request.message, &converted)
}

fn parse_form_mode(
    message: &str,
    schema: &schema::ElicitationSchema,
) -> Result<FormInteraction, Error> {
    if let Some(required) = &schema.required {
        for key in required {
            if !schema.properties.contains_key(key) {
                return Err(Error::invalid_params().data(format!(
                    "ACP elicitation required field `{key}` is missing from properties"
                )));
            }
        }
    }
    if let Some(question) = question::try_question(message, schema) {
        return Ok(question);
    }
    let params = parse_form(message, schema)?;
    Ok(FormInteraction::Form { params })
}

/// Stage 1B: map ACP elicitation schemas onto universal `UserFormParams`.
fn parse_form(message: &str, schema: &schema::ElicitationSchema) -> Result<UserFormParams, Error> {
    if schema.properties.is_empty() {
        return Err(Error::invalid_params().data("ACP form must define at least one field"));
    }
    let (title, message_desc) = match schema
        .title
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(title) => (
            title.to_owned(),
            Some(message).filter(|value| !value.trim().is_empty()),
        ),
        None => (message.to_owned(), None),
    };
    let description = [
        message_desc,
        schema
            .description
            .as_deref()
            .filter(|value| !value.trim().is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n");
    let description = (!description.is_empty()).then_some(description);

    let mut fields = Vec::with_capacity(schema.properties.len());
    for (name, property) in &schema.properties {
        if name.trim().is_empty() {
            return Err(Error::invalid_params().data("ACP form field name cannot be empty"));
        }
        let required = schema
            .required
            .as_ref()
            .is_some_and(|keys| keys.iter().any(|key| key == name));
        fields.push(parse_field(name, required, property)?);
    }

    let params = UserFormParams {
        title,
        description,
        fields,
    };
    params
        .validate()
        .map_err(|error| Error::invalid_params().data(error.to_string()))?;
    Ok(params)
}

fn parse_field(
    name: &str,
    required: bool,
    property: &schema::ElicitationPropertySchema,
) -> Result<UserFormField, Error> {
    let field = match property {
        schema::ElicitationPropertySchema::String(string) => {
            let label = field_label(name, string.title.as_deref());
            let kind = match (&string.enum_values, &string.one_of) {
                (Some(_), Some(_)) => {
                    return Err(Error::invalid_params().data(format!(
                        "ACP form field `{name}` cannot set both enum and oneOf"
                    )));
                }
                (Some(values), None) => {
                    reject_text_constraints_on_select(name, string)?;
                    UserFormFieldKind::SingleSelect {
                        options: values
                            .iter()
                            .map(|value| UserFormOption {
                                id: value.clone(),
                                label: value.clone(),
                                description: None,
                            })
                            .collect(),
                        default: string.default.clone(),
                    }
                }
                (None, Some(options)) => {
                    reject_text_constraints_on_select(name, string)?;
                    UserFormFieldKind::SingleSelect {
                        options: enum_options_to_form(options),
                        default: string.default.clone(),
                    }
                }
                (None, None) => UserFormFieldKind::Text {
                    min_length: string.min_length,
                    max_length: string.max_length,
                    format: string.format.as_ref().map(|format| match format {
                        schema::StringFormat::Email => UserFormTextFormat::Email,
                        schema::StringFormat::Uri => UserFormTextFormat::Uri,
                        schema::StringFormat::Date => UserFormTextFormat::Date,
                        schema::StringFormat::DateTime => UserFormTextFormat::DateTime,
                        schema::StringFormat::Other(_) | _ => UserFormTextFormat::Plain,
                    }),
                    default: string.default.clone(),
                },
            };
            UserFormField {
                name: name.to_owned(),
                label,
                description: string.description.clone(),
                required,
                kind,
            }
        }
        schema::ElicitationPropertySchema::Number(number) => UserFormField {
            name: name.to_owned(),
            label: field_label(name, number.title.as_deref()),
            description: number.description.clone(),
            required,
            kind: UserFormFieldKind::Number {
                integer: false,
                minimum: number.minimum.map(form_number).transpose()?,
                maximum: number.maximum.map(form_number).transpose()?,
                default: number.default.map(form_number).transpose()?,
            },
        },
        schema::ElicitationPropertySchema::Integer(integer) => UserFormField {
            name: name.to_owned(),
            label: field_label(name, integer.title.as_deref()),
            description: integer.description.clone(),
            required,
            kind: UserFormFieldKind::Number {
                integer: true,
                minimum: integer
                    .minimum
                    .map(|v| safe_form_integer(name, v))
                    .transpose()?,
                maximum: integer
                    .maximum
                    .map(|v| safe_form_integer(name, v))
                    .transpose()?,
                default: integer
                    .default
                    .map(|v| safe_form_integer(name, v))
                    .transpose()?,
            },
        },
        schema::ElicitationPropertySchema::Boolean(boolean) => UserFormField {
            name: name.to_owned(),
            label: field_label(name, boolean.title.as_deref()),
            description: boolean.description.clone(),
            required,
            kind: UserFormFieldKind::Boolean {
                default: boolean.default,
            },
        },
        schema::ElicitationPropertySchema::Array(array) => {
            let options = match &array.items {
                schema::MultiSelectItems::String(items) => items
                    .values
                    .iter()
                    .map(|value| UserFormOption {
                        id: value.clone(),
                        label: value.clone(),
                        description: None,
                    })
                    .collect(),
                schema::MultiSelectItems::Titled(items) => enum_options_to_form(&items.options),
                schema::MultiSelectItems::Other(_) | _ => {
                    return Err(Error::invalid_params().data(format!(
                        "ACP form field `{name}` uses unsupported multi-select item schema"
                    )));
                }
            };
            if let (Some(min), Some(max)) = (array.min_items, array.max_items) {
                if min > max {
                    return Err(Error::invalid_params()
                        .data(format!("ACP form field `{name}` has minItems > maxItems")));
                }
            }
            let min_items = array
                .min_items
                .map(u32::try_from)
                .transpose()
                .map_err(|_| {
                    Error::invalid_params().data(format!(
                        "ACP form field `{name}` minItems exceeds supported range"
                    ))
                })?;
            let max_items = array
                .max_items
                .map(|value| u32::try_from(value).unwrap_or(u32::MAX));
            UserFormField {
                name: name.to_owned(),
                label: field_label(name, array.title.as_deref()),
                description: array.description.clone(),
                required,
                kind: UserFormFieldKind::MultiSelect {
                    options,
                    min_items,
                    max_items,
                    default: array.default.clone(),
                },
            }
        }
        schema::ElicitationPropertySchema::Other(_) | _ => {
            return Err(Error::invalid_params().data(format!(
                "ACP form field `{name}` uses an unsupported property schema"
            )));
        }
    };
    Ok(field)
}

fn reject_text_constraints_on_select(
    name: &str,
    string: &schema::StringPropertySchema,
) -> Result<(), Error> {
    if string.min_length.is_some() || string.max_length.is_some() || string.format.is_some() {
        return Err(Error::invalid_params().data(format!(
            "ACP select field `{name}` cannot specify string length or format constraints"
        )));
    }
    Ok(())
}

fn field_label(name: &str, title: Option<&str>) -> String {
    title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(name)
        .to_owned()
}

fn enum_options_to_form(options: &[schema::EnumOption]) -> Vec<UserFormOption> {
    options
        .iter()
        .map(|option| UserFormOption {
            id: option.value.clone(),
            label: option.title.clone(),
            description: option.description.clone(),
        })
        .collect()
}

fn form_number(value: f64) -> Result<UserFormNumber, Error> {
    UserFormNumber::new(value).map_err(|error| Error::invalid_params().data(error.to_string()))
}

fn safe_form_integer(field: &str, value: i64) -> Result<UserFormNumber, Error> {
    if !(talos_types::MIN_SAFE_FORM_INTEGER..=talos_types::MAX_SAFE_FORM_INTEGER).contains(&value) {
        return Err(Error::invalid_params().data(format!(
            "ACP integer field `{field}` value {value} exceeds exact safe integer range"
        )));
    }
    form_number(value as f64)
}

fn encode_form_value(
    field: &UserFormField,
    value: &UserFormValue,
) -> AgentResult<schema::ElicitationContentValue> {
    Ok(match (&field.kind, value) {
        (UserFormFieldKind::Text { .. }, UserFormValue::Text(text)) => {
            schema::ElicitationContentValue::String(text.clone())
        }
        (UserFormFieldKind::SingleSelect { .. }, UserFormValue::Single(choice)) => {
            schema::ElicitationContentValue::String(choice.clone())
        }
        (UserFormFieldKind::MultiSelect { .. }, UserFormValue::Multi(selected)) => {
            schema::ElicitationContentValue::StringArray(selected.clone())
        }
        (UserFormFieldKind::Boolean { .. }, UserFormValue::Boolean(value)) => {
            schema::ElicitationContentValue::Boolean(*value)
        }
        (UserFormFieldKind::Number { integer: true, .. }, UserFormValue::Number(number)) => {
            let value = number.get();
            if !value.is_finite()
                || value.fract() != 0.0
                || value < (talos_types::MIN_SAFE_FORM_INTEGER as f64)
                || value > (talos_types::MAX_SAFE_FORM_INTEGER as f64)
            {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "ACP form field `{}` requires a safe 64-bit integer",
                        field.name
                    ),
                ));
            }
            schema::ElicitationContentValue::Integer(value as i64)
        }
        (UserFormFieldKind::Number { integer: false, .. }, UserFormValue::Number(number)) => {
            schema::ElicitationContentValue::Number(number.get())
        }
        _ => {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                format!(
                    "ACP form field `{}` reply does not match field kind",
                    field.name
                ),
            ))
        }
    })
}

#[cfg(test)]
#[path = "form_tests.rs"]
mod tests;
