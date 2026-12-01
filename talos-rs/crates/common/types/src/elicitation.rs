//! Typed, non-recursive external interactions shared by every product transport.

use std::collections::{BTreeMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Number;
use ts_rs::TS;

use crate::{TalosError, TalosResult};

/// Public operation identity is independent of a transport's JSON-RPC request ID.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum ExternalInteractionScope {
    Session {
        #[ts(rename = "sessionId")]
        session_id: String,
        #[ts(rename = "toolCallId")]
        tool_call_id: Option<String>,
    },
    Operation {
        #[ts(rename = "operationId")]
        operation_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalFormParams {
    pub message: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub scope: ExternalInteractionScope,
    pub fields: Vec<ExternalFormField>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalFormField {
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub kind: ExternalFormFieldKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalFormChoice {
    pub value: String,
    pub title: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExternalStringFormat {
    Email,
    Uri,
    Date,
    DateTime,
}

/// Only supported primitive controls can enter this public contract.
#[serde_with::serde_as]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum ExternalFormFieldKind {
    String {
        default: Option<String>,
        #[ts(rename = "minLength")]
        min_length: Option<u32>,
        #[ts(rename = "maxLength")]
        max_length: Option<u32>,
        format: Option<ExternalStringFormat>,
        #[ts(rename = "enumValues")]
        enum_values: Option<Vec<String>>,
        #[ts(rename = "oneOf")]
        one_of: Option<Vec<ExternalFormChoice>>,
    },
    Number {
        #[ts(type = "number | null")]
        default: Option<Number>,
        #[ts(type = "number | null")]
        minimum: Option<Number>,
        #[ts(type = "number | null")]
        maximum: Option<Number>,
    },
    Integer {
        #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
        #[schemars(with = "Option<String>")]
        #[ts(type = "string | null")]
        default: Option<i64>,
        #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
        #[schemars(with = "Option<String>")]
        #[ts(type = "string | null")]
        minimum: Option<i64>,
        #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
        #[schemars(with = "Option<String>")]
        #[ts(type = "string | null")]
        maximum: Option<i64>,
    },
    Boolean {
        default: Option<bool>,
    },
    MultiSelect {
        default: Option<Vec<String>>,
        #[ts(rename = "minItems", type = "number | null")]
        min_items: Option<u64>,
        #[ts(rename = "maxItems", type = "number | null")]
        max_items: Option<u64>,
        options: Vec<ExternalFormChoice>,
    },
}

#[serde_with::serde_as]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", content = "value", rename_all = "camelCase")]
pub enum ExternalFormValue {
    String(String),
    Number(#[ts(type = "number")] Number),
    Integer(
        #[serde_as(as = "serde_with::DisplayFromStr")]
        #[schemars(with = "String")]
        #[ts(type = "string")]
        i64,
    ),
    Boolean(bool),
    MultiSelect(Vec<String>),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum ExternalFormResponse {
    Accept {
        content: BTreeMap<String, ExternalFormValue>,
    },
    Decline,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalUrlParams {
    pub message: String,
    pub url: String,
    pub elicitation_id: String,
    pub scope: ExternalInteractionScope,
}

/// Acceptance expresses consent; only external completion resolves URL interaction.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum ExternalUrlResponse {
    Accept,
    Decline,
    Cancelled,
}

impl ExternalFormParams {
    pub fn validate_schema(&self) -> TalosResult<()> {
        let mut names = HashSet::new();
        if self.fields.len() > 64 {
            return Err(invalid("Form has too many fields"));
        }
        for field in &self.fields {
            if field.name.is_empty() || !names.insert(&field.name) {
                return Err(invalid("Form field names must be unique and nonempty"));
            }
            field.kind.validate_schema()?;
        }
        Ok(())
    }

    pub fn validate_response(&self, response: &ExternalFormResponse) -> TalosResult<()> {
        let ExternalFormResponse::Accept { content } = response else {
            return Ok(());
        };
        self.validate_schema()?;
        if content
            .keys()
            .any(|name| !self.fields.iter().any(|field| field.name == *name))
        {
            return Err(invalid("Form response contains an unknown field"));
        }
        for field in &self.fields {
            match content.get(&field.name) {
                Some(value) => field
                    .kind
                    .validate_value(value)
                    .map_err(|error| error.context(format!("form field '{}'", field.name)))?,
                None if field.required => return Err(invalid("A required form field is missing")),
                None => {}
            }
        }
        Ok(())
    }
}

impl ExternalFormFieldKind {
    fn validate_schema(&self) -> TalosResult<()> {
        match self {
            Self::String {
                min_length,
                max_length,
                enum_values,
                one_of,
                ..
            } => {
                if (enum_values.is_some() && one_of.is_some())
                    || inverted(*min_length, *max_length)
                    || enum_values.as_ref().is_some_and(|values| {
                        values.is_empty()
                            || values.iter().collect::<HashSet<_>>().len() != values.len()
                    })
                    || one_of
                        .as_ref()
                        .is_some_and(|values| values.is_empty() || !unique_choices(values))
                {
                    return Err(invalid("String form constraints are invalid"));
                }
            }
            Self::Number {
                minimum, maximum, ..
            } => {
                if inverted(
                    minimum.as_ref().and_then(Number::as_f64),
                    maximum.as_ref().and_then(Number::as_f64),
                ) {
                    return Err(invalid("Number form bounds are invalid"));
                }
            }
            Self::Integer {
                minimum, maximum, ..
            } => {
                if inverted(*minimum, *maximum) {
                    return Err(invalid("Integer form bounds are invalid"));
                }
            }
            Self::MultiSelect {
                min_items,
                max_items,
                options,
                ..
            } => {
                if inverted(*min_items, *max_items)
                    || options.is_empty()
                    || !unique_choices(options)
                {
                    return Err(invalid("Multi-select form constraints are invalid"));
                }
            }
            Self::Boolean { .. } => {}
        }
        if let Some(value) = self.default_value() {
            self.validate_value(&value)?;
        }
        Ok(())
    }

    pub fn default_value(&self) -> Option<ExternalFormValue> {
        match self {
            Self::String { default, .. } => default.clone().map(ExternalFormValue::String),
            Self::Number { default, .. } => default.clone().map(ExternalFormValue::Number),
            Self::Integer { default, .. } => default.map(ExternalFormValue::Integer),
            Self::Boolean { default } => default.map(ExternalFormValue::Boolean),
            Self::MultiSelect { default, .. } => {
                default.clone().map(ExternalFormValue::MultiSelect)
            }
        }
    }

    pub fn validate_value(&self, value: &ExternalFormValue) -> TalosResult<()> {
        let valid = match (self, value) {
            (
                Self::String {
                    min_length,
                    max_length,
                    format,
                    enum_values,
                    one_of,
                    ..
                },
                ExternalFormValue::String(value),
            ) => {
                let length = value.chars().count() as u64;
                in_bounds(length, min_length.map(u64::from), max_length.map(u64::from))
                    && enum_values
                        .as_ref()
                        .is_none_or(|values| values.contains(value))
                    && one_of
                        .as_ref()
                        .is_none_or(|values| values.iter().any(|choice| choice.value == *value))
                    && format.is_none_or(|format| valid_format(format, value))
            }
            (
                Self::Number {
                    minimum, maximum, ..
                },
                ExternalFormValue::Number(value),
            ) => value.as_f64().is_some_and(|value| {
                in_bounds(
                    value,
                    minimum.as_ref().and_then(Number::as_f64),
                    maximum.as_ref().and_then(Number::as_f64),
                )
            }),
            (
                Self::Number {
                    minimum, maximum, ..
                },
                ExternalFormValue::Integer(value),
            ) => in_bounds(
                *value as f64,
                minimum.as_ref().and_then(Number::as_f64),
                maximum.as_ref().and_then(Number::as_f64),
            ),
            (
                Self::Integer {
                    minimum, maximum, ..
                },
                ExternalFormValue::Integer(value),
            ) => in_bounds(*value, *minimum, *maximum),
            (Self::Boolean { .. }, ExternalFormValue::Boolean(_)) => true,
            (
                Self::MultiSelect {
                    min_items,
                    max_items,
                    options,
                    ..
                },
                ExternalFormValue::MultiSelect(values),
            ) => {
                in_bounds(values.len() as u64, *min_items, *max_items)
                    && values.iter().collect::<HashSet<_>>().len() == values.len()
                    && values
                        .iter()
                        .all(|value| options.iter().any(|option| option.value == *value))
            }
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(invalid(
                "Form response does not satisfy its typed constraints",
            ))
        }
    }
}

impl ExternalUrlParams {
    pub fn validate(&self) -> TalosResult<()> {
        let url = url::Url::parse(&self.url)
            .map_err(|_| invalid("External interaction URL is invalid"))?;
        if self.elicitation_id.is_empty()
            || !matches!(url.scheme(), "https" | "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid(
                "External interaction URL must identify an HTTP host without credentials",
            ));
        }
        Ok(())
    }
}

fn valid_format(format: ExternalStringFormat, value: &str) -> bool {
    match format {
        ExternalStringFormat::Email => email_address::EmailAddress::is_valid(value),
        ExternalStringFormat::Uri => url::Url::parse(value).is_ok(),
        ExternalStringFormat::Date => {
            value.len() == 10 && chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
        }
        ExternalStringFormat::DateTime => chrono::DateTime::parse_from_rfc3339(value).is_ok(),
    }
}
fn unique_choices(choices: &[ExternalFormChoice]) -> bool {
    choices
        .iter()
        .map(|choice| &choice.value)
        .collect::<HashSet<_>>()
        .len()
        == choices.len()
}
fn inverted<T: PartialOrd>(minimum: Option<T>, maximum: Option<T>) -> bool {
    matches!((minimum, maximum), (Some(min), Some(max)) if min > max)
}
fn in_bounds<T: PartialOrd>(value: T, minimum: Option<T>, maximum: Option<T>) -> bool {
    minimum.is_none_or(|minimum| value >= minimum) && maximum.is_none_or(|maximum| value <= maximum)
}
fn invalid(message: &str) -> TalosError {
    TalosError::new(talos_error::ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
#[path = "elicitation_tests.rs"]
mod tests;
