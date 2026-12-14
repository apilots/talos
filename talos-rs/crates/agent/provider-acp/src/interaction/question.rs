//! Stage 1A compatibility adapter mapping 1-question and 1-question+custom-answer
//! ACP elicitations onto Talos `QuestionParams` / `QuestionAnswer`.

use std::collections::HashSet;

use agent_client_protocol::v2::schema;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    QuestionAnswer, QuestionOption, QuestionParams, UserActionParams, UserActionResponse,
};

use super::FormInteraction;

/// Recognizes single-field text/choice/boolean OR 1-question + custom-answer shapes.
pub(super) fn try_question(
    message: &str,
    schema: &schema::ElicitationSchema,
) -> Option<FormInteraction> {
    if schema.properties.len() == 1 {
        let (field, property) = schema.properties.first()?;
        if field.trim().is_empty() || schema.required.iter().flatten().any(|key| key != field) {
            return None;
        }
        return single_field_question(message, schema, field, property);
    }
    if schema.properties.len() == 2 && schema.required.iter().flatten().next().is_none() {
        let mut iter = schema.properties.iter();
        let (k0, p0) = iter.next()?;
        let (k1, p1) = iter.next()?;
        return two_field_custom_question(message, schema, (k0, p0), (k1, p1))
            .or_else(|| two_field_custom_question(message, schema, (k1, p1), (k0, p0)));
    }
    None
}

pub(super) fn build_question_response(
    field: &str,
    custom_field: Option<&str>,
    boolean: bool,
    params: &QuestionParams,
    response: &UserActionResponse,
) -> AgentResult<schema::CreateElicitationResponse> {
    UserActionParams::Question(params.clone()).validate_response(response)?;
    let (key, value) = match response {
        UserActionResponse::Question(QuestionAnswer::SelectedOption { option_id }) if boolean => (
            field.to_owned(),
            schema::ElicitationContentValue::Boolean(option_id == "true"),
        ),
        UserActionResponse::Question(QuestionAnswer::SelectedOption { option_id }) => (
            field.to_owned(),
            schema::ElicitationContentValue::String(option_id.clone()),
        ),
        UserActionResponse::Question(QuestionAnswer::FreeForm { text }) => {
            if let Some(custom) = custom_field {
                (
                    custom.to_owned(),
                    schema::ElicitationContentValue::String(text.clone()),
                )
            } else if params.options.is_empty() {
                (
                    field.to_owned(),
                    schema::ElicitationContentValue::String(text.clone()),
                )
            } else {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "ACP choice requires an advertised option",
                ));
            }
        }
        _ => {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP question reply has an incompatible response type",
            ))
        }
    };
    let mut accept = schema::ElicitationAcceptAction::new();
    accept
        .content
        .get_or_insert_with(Default::default)
        .insert(key, value);
    Ok(schema::CreateElicitationResponse::new(
        schema::ElicitationAction::Accept(accept),
    ))
}

fn single_field_question(
    message: &str,
    schema: &schema::ElicitationSchema,
    field: &str,
    property: &schema::ElicitationPropertySchema,
) -> Option<FormInteraction> {
    let (title, description, options, boolean) = match property {
        schema::ElicitationPropertySchema::String(string)
            if string.min_length.is_none()
                && string.max_length.is_none()
                && string.format.is_none()
                && string.default.is_none() =>
        {
            let options = match (&string.enum_values, &string.one_of) {
                (None, None) => Vec::new(),
                (Some(_), Some(_)) => return None,
                (Some(values), None) if !values.is_empty() => values
                    .iter()
                    .map(|value| QuestionOption {
                        id: value.clone(),
                        label: value.clone(),
                        description: String::new(),
                    })
                    .collect(),
                (None, Some(values)) if !values.is_empty() => enum_options_to_question(values),
                _ => return None,
            };
            (&string.title, &string.description, options, false)
        }
        schema::ElicitationPropertySchema::Boolean(value) if value.default.is_none() => (
            &value.title,
            &value.description,
            vec![
                QuestionOption {
                    id: "true".into(),
                    label: "true".into(),
                    description: String::new(),
                },
                QuestionOption {
                    id: "false".into(),
                    label: "false".into(),
                    description: String::new(),
                },
            ],
            true,
        ),
        _ => return None,
    };
    validate_question_options(&options)?;
    Some(FormInteraction::Question {
        field: field.to_owned(),
        custom_field: None,
        boolean,
        params: QuestionParams {
            header: title
                .as_ref()
                .or(schema.title.as_ref())
                .map_or_else(|| field.to_owned(), Clone::clone),
            question: join_question(
                message,
                schema.description.as_deref(),
                description.as_deref(),
            ),
            options,
        },
    })
}

fn two_field_custom_question(
    message: &str,
    schema: &schema::ElicitationSchema,
    (choice_key, choice_prop): (&str, &schema::ElicitationPropertySchema),
    (custom_key, custom_prop): (&str, &schema::ElicitationPropertySchema),
) -> Option<FormInteraction> {
    if choice_key.trim().is_empty() || custom_key.trim().is_empty() {
        return None;
    }
    let schema::ElicitationPropertySchema::String(choice) = choice_prop else {
        return None;
    };
    if choice.min_length.is_some()
        || choice.max_length.is_some()
        || choice.format.is_some()
        || choice.default.is_some()
    {
        return None;
    }
    let options = match (&choice.enum_values, &choice.one_of) {
        (Some(values), None) if !values.is_empty() => values
            .iter()
            .map(|value| QuestionOption {
                id: value.clone(),
                label: value.clone(),
                description: String::new(),
            })
            .collect(),
        (None, Some(values)) if !values.is_empty() => enum_options_to_question(values),
        _ => return None,
    };
    validate_question_options(&options)?;
    let schema::ElicitationPropertySchema::String(custom) = custom_prop else {
        return None;
    };
    if custom.enum_values.is_some()
        || custom.one_of.is_some()
        || custom.min_length.is_some()
        || custom.max_length.is_some()
        || custom.format.is_some()
        || custom.default.is_some()
        || !is_custom_answer_field(choice_key, custom_key, custom)
    {
        return None;
    }
    Some(FormInteraction::Question {
        field: choice_key.to_owned(),
        custom_field: Some(custom_key.to_owned()),
        boolean: false,
        params: QuestionParams {
            header: choice
                .title
                .as_ref()
                .or(schema.title.as_ref())
                .map_or_else(|| choice_key.to_owned(), Clone::clone),
            question: join_question(
                message,
                schema.description.as_deref(),
                choice.description.as_deref(),
            ),
            options,
        },
    })
}

fn is_custom_answer_field(
    choice_key: &str,
    custom_key: &str,
    custom: &schema::StringPropertySchema,
) -> bool {
    let ck = custom_key.trim().to_ascii_lowercase();
    let pk = choice_key.trim().to_ascii_lowercase();
    if matches!(
        ck.as_str(),
        "custom"
            | "other"
            | "custom_answer"
            | "customanswer"
            | "other_answer"
            | "otheranswer"
            | "freeform"
            | "free_form"
            | "_other"
            | "_custom"
    ) || ck == format!("{pk}_custom")
        || ck == format!("{pk}_other")
        || ck == format!("custom_{pk}")
        || ck == format!("other_{pk}")
    {
        return true;
    }
    custom.title.as_deref().is_some_and(|title| {
        let t = title.trim().to_ascii_lowercase();
        matches!(
            t.as_str(),
            "other" | "custom" | "custom answer" | "other answer"
        ) || t.starts_with("custom ")
            || t.starts_with("other ")
            || t.starts_with("or type ")
            || t.starts_with("or enter ")
    })
}

fn enum_options_to_question(values: &[schema::EnumOption]) -> Vec<QuestionOption> {
    values
        .iter()
        .map(|choice| QuestionOption {
            id: choice.value.clone(),
            label: choice.title.clone(),
            description: choice.description.clone().unwrap_or_default(),
        })
        .collect()
}

fn validate_question_options(options: &[QuestionOption]) -> Option<()> {
    let mut ids = HashSet::new();
    if options.iter().any(|option| {
        option.id.trim().is_empty() || option.label.trim().is_empty() || !ids.insert(&option.id)
    }) {
        return None;
    }
    Some(())
}

fn join_question(
    message: &str,
    schema_description: Option<&str>,
    field_description: Option<&str>,
) -> String {
    [Some(message), schema_description, field_description]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}
