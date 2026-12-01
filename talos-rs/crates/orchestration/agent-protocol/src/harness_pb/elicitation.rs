use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::*;

use super::invalid;

pub(super) fn encode_scope(scope: ExternalInteractionScope) -> pb::ExternalInteractionScope {
    use pb::external_interaction_scope::Scope;
    pb::ExternalInteractionScope {
        scope: Some(match scope {
            ExternalInteractionScope::Session {
                session_id,
                tool_call_id,
            } => Scope::Session(pb::ExternalSessionScope {
                session_id,
                tool_call_id,
            }),
            ExternalInteractionScope::Operation { operation_id } => {
                Scope::Operation(pb::ExternalOperationScope { operation_id })
            }
        }),
    }
}

pub(super) fn decode_scope(
    scope: Option<pb::ExternalInteractionScope>,
) -> TalosResult<ExternalInteractionScope> {
    use pb::external_interaction_scope::Scope;
    Ok(
        match scope.ok_or_else(invalid)?.scope.ok_or_else(invalid)? {
            Scope::Session(scope) => ExternalInteractionScope::Session {
                session_id: scope.session_id,
                tool_call_id: scope.tool_call_id,
            },
            Scope::Operation(scope) => ExternalInteractionScope::Operation {
                operation_id: scope.operation_id,
            },
        },
    )
}

fn encode_number(number: serde_json::Number) -> pb::ExternalDecimalNumber {
    pb::ExternalDecimalNumber {
        value: number.to_string(),
    }
}
fn decode_number(number: pb::ExternalDecimalNumber) -> TalosResult<serde_json::Number> {
    serde_json::from_str(&number.value).map_err(|_| invalid())
}
fn encode_choices(choices: Vec<ExternalFormChoice>) -> Vec<pb::ExternalFormChoice> {
    choices
        .into_iter()
        .map(|choice| pb::ExternalFormChoice {
            value: choice.value,
            title: choice.title,
            description: choice.description,
        })
        .collect()
}
fn decode_choices(choices: Vec<pb::ExternalFormChoice>) -> Vec<ExternalFormChoice> {
    choices
        .into_iter()
        .map(|choice| ExternalFormChoice {
            value: choice.value,
            title: choice.title,
            description: choice.description,
        })
        .collect()
}

pub(super) fn encode_form(form: ExternalFormParams) -> pb::ExternalForm {
    use pb::external_form_field::Kind;
    pb::ExternalForm {
        message: form.message,
        title: form.title,
        description: form.description,
        scope: Some(encode_scope(form.scope)),
        fields: form
            .fields
            .into_iter()
            .map(|field| pb::ExternalFormField {
                name: field.name,
                title: field.title,
                description: field.description,
                required: field.required,
                kind: Some(match field.kind {
                    ExternalFormFieldKind::String {
                        default,
                        min_length,
                        max_length,
                        format,
                        enum_values,
                        one_of,
                    } => Kind::String(pb::ExternalStringField {
                        default,
                        min_length,
                        max_length,
                        format: format.map(|format| match format {
                            ExternalStringFormat::Email => pb::ExternalStringFormat::Email,
                            ExternalStringFormat::Uri => pb::ExternalStringFormat::Uri,
                            ExternalStringFormat::Date => pb::ExternalStringFormat::Date,
                            ExternalStringFormat::DateTime => pb::ExternalStringFormat::DateTime,
                        } as i32),
                        enum_values: enum_values.map(|values| pb::ExternalStringValues { values }),
                        one_of: one_of.map(|choices| pb::ExternalFormChoices {
                            values: encode_choices(choices),
                        }),
                    }),
                    ExternalFormFieldKind::Number {
                        default,
                        minimum,
                        maximum,
                    } => Kind::Number(pb::ExternalNumberField {
                        default: default.map(encode_number),
                        minimum: minimum.map(encode_number),
                        maximum: maximum.map(encode_number),
                    }),
                    ExternalFormFieldKind::Integer {
                        default,
                        minimum,
                        maximum,
                    } => Kind::Integer(pb::ExternalIntegerField {
                        default,
                        minimum,
                        maximum,
                    }),
                    ExternalFormFieldKind::Boolean { default } => {
                        Kind::Boolean(pb::ExternalBooleanField { default })
                    }
                    ExternalFormFieldKind::MultiSelect {
                        default,
                        min_items,
                        max_items,
                        options,
                    } => Kind::MultiSelect(pb::ExternalMultiSelectField {
                        default: default.map(|values| pb::ExternalStringValues { values }),
                        min_items,
                        max_items,
                        options: encode_choices(options),
                    }),
                }),
            })
            .collect(),
    }
}

pub(super) fn decode_form(form: pb::ExternalForm) -> TalosResult<ExternalFormParams> {
    use pb::external_form_field::Kind;
    let form = ExternalFormParams {
        message: form.message,
        title: form.title,
        description: form.description,
        scope: decode_scope(form.scope)?,
        fields: form
            .fields
            .into_iter()
            .map(|field| {
                Ok(ExternalFormField {
                    name: field.name,
                    title: field.title,
                    description: field.description,
                    required: field.required,
                    kind: match field.kind.ok_or_else(invalid)? {
                        Kind::String(field) => ExternalFormFieldKind::String {
                            default: field.default,
                            min_length: field.min_length,
                            max_length: field.max_length,
                            format: field
                                .format
                                .map(|format| {
                                    Ok(match pb::ExternalStringFormat::try_from(format) {
                                        Ok(pb::ExternalStringFormat::Email) => {
                                            ExternalStringFormat::Email
                                        }
                                        Ok(pb::ExternalStringFormat::Uri) => {
                                            ExternalStringFormat::Uri
                                        }
                                        Ok(pb::ExternalStringFormat::Date) => {
                                            ExternalStringFormat::Date
                                        }
                                        Ok(pb::ExternalStringFormat::DateTime) => {
                                            ExternalStringFormat::DateTime
                                        }
                                        _ => return Err(invalid()),
                                    })
                                })
                                .transpose()?,
                            enum_values: field.enum_values.map(|values| values.values),
                            one_of: field.one_of.map(|choices| decode_choices(choices.values)),
                        },
                        Kind::Number(field) => ExternalFormFieldKind::Number {
                            default: field.default.map(decode_number).transpose()?,
                            minimum: field.minimum.map(decode_number).transpose()?,
                            maximum: field.maximum.map(decode_number).transpose()?,
                        },
                        Kind::Integer(field) => ExternalFormFieldKind::Integer {
                            default: field.default,
                            minimum: field.minimum,
                            maximum: field.maximum,
                        },
                        Kind::Boolean(field) => ExternalFormFieldKind::Boolean {
                            default: field.default,
                        },
                        Kind::MultiSelect(field) => ExternalFormFieldKind::MultiSelect {
                            default: field.default.map(|values| values.values),
                            min_items: field.min_items,
                            max_items: field.max_items,
                            options: decode_choices(field.options),
                        },
                    },
                })
            })
            .collect::<TalosResult<_>>()?,
    };
    form.validate_schema()?;
    Ok(form)
}

pub(super) fn encode_url(url: ExternalUrlParams) -> pb::ExternalUrl {
    pb::ExternalUrl {
        message: url.message,
        url: url.url,
        elicitation_id: url.elicitation_id,
        scope: Some(encode_scope(url.scope)),
    }
}
pub(super) fn decode_url(url: pb::ExternalUrl) -> TalosResult<ExternalUrlParams> {
    let url = ExternalUrlParams {
        message: url.message,
        url: url.url,
        elicitation_id: url.elicitation_id,
        scope: decode_scope(url.scope)?,
    };
    url.validate()?;
    Ok(url)
}

pub(super) fn encode_form_response(response: ExternalFormResponse) -> pb::ExternalFormResponse {
    use pb::external_form_response::Response;
    pb::ExternalFormResponse {
        response: Some(match response {
            ExternalFormResponse::Accept { content } => Response::Accept(pb::ExternalFormContent {
                entries: content
                    .into_iter()
                    .map(|(name, value)| pb::ExternalFormEntry {
                        name,
                        value: Some(encode_value(value)),
                    })
                    .collect(),
            }),
            ExternalFormResponse::Decline => Response::Decline(pb::ExternalInteractionEmpty {}),
            ExternalFormResponse::Cancelled => Response::Cancelled(pb::ExternalInteractionEmpty {}),
        }),
    }
}

pub(super) fn decode_form_response(
    response: pb::ExternalFormResponse,
) -> TalosResult<ExternalFormResponse> {
    use pb::external_form_response::Response;
    Ok(match response.response.ok_or_else(invalid)? {
        Response::Accept(values) => {
            let mut content = std::collections::BTreeMap::new();
            for entry in values.entries {
                if content
                    .insert(entry.name, decode_value(entry.value.ok_or_else(invalid)?)?)
                    .is_some()
                {
                    return Err(invalid());
                }
            }
            ExternalFormResponse::Accept { content }
        }
        Response::Decline(_) => ExternalFormResponse::Decline,
        Response::Cancelled(_) => ExternalFormResponse::Cancelled,
    })
}

fn encode_value(value: ExternalFormValue) -> pb::ExternalFormValue {
    use pb::external_form_value::Value;
    pb::ExternalFormValue {
        value: Some(match value {
            ExternalFormValue::String(value) => Value::String(value),
            ExternalFormValue::Number(value) => Value::Number(encode_number(value)),
            ExternalFormValue::Integer(value) => Value::Integer(value),
            ExternalFormValue::Boolean(value) => Value::Boolean(value),
            ExternalFormValue::MultiSelect(values) => {
                Value::MultiSelect(pb::ExternalStringValues { values })
            }
        }),
    }
}
fn decode_value(value: pb::ExternalFormValue) -> TalosResult<ExternalFormValue> {
    use pb::external_form_value::Value;
    Ok(match value.value.ok_or_else(invalid)? {
        Value::String(value) => ExternalFormValue::String(value),
        Value::Number(value) => ExternalFormValue::Number(decode_number(value)?),
        Value::Integer(value) => ExternalFormValue::Integer(value),
        Value::Boolean(value) => ExternalFormValue::Boolean(value),
        Value::MultiSelect(values) => ExternalFormValue::MultiSelect(values.values),
    })
}

pub(super) fn encode_url_response(response: ExternalUrlResponse) -> i32 {
    (match response {
        ExternalUrlResponse::Accept => pb::ExternalUrlResponse::Accept,
        ExternalUrlResponse::Decline => pb::ExternalUrlResponse::Decline,
        ExternalUrlResponse::Cancelled => pb::ExternalUrlResponse::Cancelled,
    }) as i32
}
pub(super) fn decode_url_response(response: i32) -> TalosResult<ExternalUrlResponse> {
    Ok(match pb::ExternalUrlResponse::try_from(response) {
        Ok(pb::ExternalUrlResponse::Accept) => ExternalUrlResponse::Accept,
        Ok(pb::ExternalUrlResponse::Decline) => ExternalUrlResponse::Decline,
        Ok(pb::ExternalUrlResponse::Cancelled) => ExternalUrlResponse::Cancelled,
        _ => return Err(invalid()),
    })
}
