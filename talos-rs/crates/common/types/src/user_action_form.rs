use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};
use ts_rs::TS;

/// Validated finite `f64` wrapper for structured form numeric constraints and values.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, JsonSchema, TS)]
#[schemars(transparent)]
#[ts(as = "f64")]
pub struct UserFormNumber(f64);

impl Eq for UserFormNumber {}

impl UserFormNumber {
    /// Construct a finite form number, rejecting `NaN`/infinity and normalizing `-0.0` to `0.0`.
    pub fn new(value: f64) -> TalosResult<Self> {
        if !value.is_finite() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "form number must be finite",
            ));
        }
        Ok(Self(if value == 0.0 { 0.0 } else { value }))
    }

    pub fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for UserFormNumber {
    type Error = TalosError;

    fn try_from(value: f64) -> TalosResult<Self> {
        Self::new(value)
    }
}

impl From<UserFormNumber> for f64 {
    fn from(value: UserFormNumber) -> Self {
        value.0
    }
}

impl Serialize for UserFormNumber {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_f64(self.0)
    }
}

impl<'de> Deserialize<'de> for UserFormNumber {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = f64::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

/// Ordered multi-field user input form requested by an Agent or Tool.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserFormParams {
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    pub fields: Vec<UserFormField>,
}

/// Single ordered field inside a `UserFormParams` request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserFormField {
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    pub required: bool,
    pub kind: UserFormFieldKind,
}

/// Text format constraints supported on a `UserFormFieldKind::Text` field.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum UserFormTextFormat {
    Plain,
    Email,
    Uri,
    Date,
    DateTime,
}

/// Selectable option for `SingleSelect` and `MultiSelect` form fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserFormOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// Typed field schema and defaults supported by universal Talos forms.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum UserFormFieldKind {
    Text {
        #[serde(default)]
        #[schemars(rename = "minLength")]
        #[ts(rename = "minLength")]
        min_length: Option<u32>,
        #[serde(default)]
        #[schemars(rename = "maxLength")]
        #[ts(rename = "maxLength")]
        max_length: Option<u32>,
        #[serde(default)]
        format: Option<UserFormTextFormat>,
        #[serde(default)]
        default: Option<String>,
    },
    SingleSelect {
        options: Vec<UserFormOption>,
        #[serde(default)]
        default: Option<String>,
    },
    MultiSelect {
        options: Vec<UserFormOption>,
        #[serde(default)]
        #[schemars(rename = "minItems")]
        #[ts(rename = "minItems")]
        min_items: Option<u32>,
        #[serde(default)]
        #[schemars(rename = "maxItems")]
        #[ts(rename = "maxItems")]
        max_items: Option<u32>,
        #[serde(default)]
        default: Option<Vec<String>>,
    },
    Boolean {
        #[serde(default)]
        default: Option<bool>,
    },
    Number {
        integer: bool,
        #[serde(default)]
        minimum: Option<UserFormNumber>,
        #[serde(default)]
        maximum: Option<UserFormNumber>,
        #[serde(default)]
        default: Option<UserFormNumber>,
    },
}

/// Two-state Talos response for a `UserActionParams::Form` action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum UserFormResponse {
    Submitted {
        values: BTreeMap<String, UserFormValue>,
    },
    Cancelled,
}

/// Typed field value submitted inside `UserFormResponse::Submitted`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum UserFormValue {
    Text(String),
    Single(String),
    Multi(Vec<String>),
    Boolean(bool),
    Number(UserFormNumber),
}

impl UserFormParams {
    /// Validate that the form definition itself has non-empty unique fields and satisfiable constraints.
    pub fn validate(&self) -> TalosResult<()> {
        if self.title.trim().is_empty() {
            return Err(invalid_request("form title cannot be empty"));
        }
        if self.fields.is_empty() {
            return Err(invalid_request("form must contain at least one field"));
        }
        let mut names = BTreeSet::new();
        for field in &self.fields {
            if field.name.trim().is_empty() || field.label.trim().is_empty() {
                return Err(invalid_request("form field name and label cannot be empty"));
            }
            if !names.insert(field.name.as_str()) {
                return Err(invalid_request(format!(
                    "duplicate form field name `{}`",
                    field.name
                )));
            }
            validate_field_definition(field)?;
        }
        Ok(())
    }

    /// Validate a `UserFormResponse` against this form's fields and constraints.
    pub fn validate_response(&self, response: &UserFormResponse) -> TalosResult<()> {
        let UserFormResponse::Submitted { values } = response else {
            return Ok(());
        };
        let known: BTreeMap<&str, &UserFormField> = self
            .fields
            .iter()
            .map(|field| (field.name.as_str(), field))
            .collect();
        for key in values.keys() {
            if !known.contains_key(key.as_str()) {
                return Err(invalid_request(format!(
                    "form response contains unknown field `{key}`"
                )));
            }
        }
        for field in &self.fields {
            match values.get(&field.name) {
                None => {
                    if field.required {
                        return Err(invalid_request(format!(
                            "required form field `{}` is missing",
                            field.name
                        )));
                    }
                }
                Some(value) => validate_field_value(field, value)?,
            }
        }
        Ok(())
    }
}

fn validate_field_definition(field: &UserFormField) -> TalosResult<()> {
    match &field.kind {
        UserFormFieldKind::Text {
            min_length,
            max_length,
            format,
            default,
        } => {
            if let (Some(min), Some(max)) = (min_length, max_length) {
                if min > max {
                    return Err(invalid_request(format!(
                        "form field `{}` has min_length > max_length",
                        field.name
                    )));
                }
            }
            if let Some(default) = default {
                validate_text_value(
                    &field.name,
                    false,
                    *min_length,
                    *max_length,
                    *format,
                    default,
                )?;
            }
        }
        UserFormFieldKind::SingleSelect { options, default } => {
            let ids = validate_options(&field.name, options)?;
            if let Some(default) = default {
                if !ids.contains(default.as_str()) {
                    return Err(invalid_request(format!(
                        "form field `{}` default `{default}` is not in options",
                        field.name
                    )));
                }
            }
        }
        UserFormFieldKind::MultiSelect {
            options,
            min_items,
            max_items,
            default,
        } => {
            let ids = validate_options(&field.name, options)?;
            if let (Some(min), Some(max)) = (min_items, max_items) {
                if min > max {
                    return Err(invalid_request(format!(
                        "form field `{}` has min_items > max_items",
                        field.name
                    )));
                }
            }
            if let Some(min) = min_items {
                if (*min as usize) > options.len() {
                    return Err(invalid_request(format!(
                        "form field `{}` min_items exceeds option count",
                        field.name
                    )));
                }
            }
            if field.required && min_items.is_none() && *max_items == Some(0) {
                return Err(invalid_request(format!(
                    "form field `{}` is required but max_items is 0",
                    field.name
                )));
            }
            if let Some(default) = default {
                validate_multi_value(&field.name, false, &ids, *min_items, *max_items, default)?;
            }
        }
        UserFormFieldKind::Boolean { .. } => {}
        UserFormFieldKind::Number {
            integer,
            minimum,
            maximum,
            default,
        } => {
            if let (Some(min), Some(max)) = (minimum, maximum) {
                if min > max {
                    return Err(invalid_request(format!(
                        "form field `{}` has minimum > maximum",
                        field.name
                    )));
                }
                if *integer && min.get().ceil() > max.get().floor() {
                    return Err(invalid_request(format!(
                        "form field `{}` integer bounds contain no integers",
                        field.name
                    )));
                }
            }
            if let Some(default) = default {
                validate_number_value(&field.name, *integer, *minimum, *maximum, *default)?;
            }
        }
    }
    Ok(())
}

fn validate_options<'a>(
    field_name: &str,
    options: &'a [UserFormOption],
) -> TalosResult<BTreeSet<&'a str>> {
    if options.is_empty() {
        return Err(invalid_request(format!(
            "form field `{field_name}` must define at least one option"
        )));
    }
    let mut ids = BTreeSet::new();
    for option in options {
        if option.id.trim().is_empty() || option.label.trim().is_empty() {
            return Err(invalid_request(format!(
                "form field `{field_name}` options require non-empty id and label"
            )));
        }
        if !ids.insert(option.id.as_str()) {
            return Err(invalid_request(format!(
                "form field `{field_name}` has duplicate option id `{}`",
                option.id
            )));
        }
    }
    Ok(ids)
}

fn validate_field_value(field: &UserFormField, value: &UserFormValue) -> TalosResult<()> {
    match (&field.kind, value) {
        (
            UserFormFieldKind::Text {
                min_length,
                max_length,
                format,
                ..
            },
            UserFormValue::Text(text),
        ) => validate_text_value(
            &field.name,
            field.required,
            *min_length,
            *max_length,
            *format,
            text,
        ),
        (UserFormFieldKind::SingleSelect { options, .. }, UserFormValue::Single(option_id)) => {
            if !options.iter().any(|option| option.id == *option_id) {
                return Err(invalid_request(format!(
                    "form field `{}` option `{option_id}` does not exist",
                    field.name
                )));
            }
            Ok(())
        }
        (
            UserFormFieldKind::MultiSelect {
                options,
                min_items,
                max_items,
                ..
            },
            UserFormValue::Multi(selected),
        ) => {
            let ids: BTreeSet<&str> = options.iter().map(|option| option.id.as_str()).collect();
            validate_multi_value(
                &field.name,
                field.required,
                &ids,
                *min_items,
                *max_items,
                selected,
            )
        }
        (UserFormFieldKind::Boolean { .. }, UserFormValue::Boolean(_)) => Ok(()),
        (
            UserFormFieldKind::Number {
                integer,
                minimum,
                maximum,
                ..
            },
            UserFormValue::Number(number),
        ) => validate_number_value(&field.name, *integer, *minimum, *maximum, *number),
        _ => Err(invalid_request(format!(
            "form field `{}` value does not match field kind",
            field.name
        ))),
    }
}

fn validate_text_value(
    field_name: &str,
    required: bool,
    min_length: Option<u32>,
    max_length: Option<u32>,
    format: Option<UserFormTextFormat>,
    text: &str,
) -> TalosResult<()> {
    if required && text.trim().is_empty() {
        return Err(invalid_request(format!(
            "required form field `{field_name}` cannot be empty"
        )));
    }
    let char_count = text.chars().count();
    if let Some(min) = min_length {
        if char_count < min as usize {
            return Err(invalid_request(format!(
                "form field `{field_name}` must be at least {min} characters"
            )));
        }
    }
    if let Some(max) = max_length {
        if char_count > max as usize {
            return Err(invalid_request(format!(
                "form field `{field_name}` must be at most {max} characters"
            )));
        }
    }
    if let Some(format) = format {
        if !text.is_empty() && !matches_text_format(format, text) {
            return Err(invalid_request(format!(
                "form field `{field_name}` does not match format `{format:?}`"
            )));
        }
    }
    Ok(())
}

fn validate_multi_value(
    field_name: &str,
    required: bool,
    valid_ids: &BTreeSet<&str>,
    min_items: Option<u32>,
    max_items: Option<u32>,
    selected: &[String],
) -> TalosResult<()> {
    let mut seen = BTreeSet::new();
    for id in selected {
        if !valid_ids.contains(id.as_str()) {
            return Err(invalid_request(format!(
                "form field `{field_name}` option `{id}` does not exist"
            )));
        }
        if !seen.insert(id.as_str()) {
            return Err(invalid_request(format!(
                "form field `{field_name}` contains duplicate selection `{id}`"
            )));
        }
    }
    if required && min_items.is_none() && selected.is_empty() {
        return Err(invalid_request(format!(
            "required form field `{field_name}` must select at least one option"
        )));
    }
    if let Some(min) = min_items {
        if selected.len() < min as usize {
            return Err(invalid_request(format!(
                "form field `{field_name}` must select at least {min} option(s)"
            )));
        }
    }
    if let Some(max) = max_items {
        if selected.len() > max as usize {
            return Err(invalid_request(format!(
                "form field `{field_name}` must select at most {max} option(s)"
            )));
        }
    }
    Ok(())
}

fn validate_number_value(
    field_name: &str,
    integer: bool,
    minimum: Option<UserFormNumber>,
    maximum: Option<UserFormNumber>,
    number: UserFormNumber,
) -> TalosResult<()> {
    if integer && number.get().fract() != 0.0 {
        return Err(invalid_request(format!(
            "form field `{field_name}` requires an integer value"
        )));
    }
    if let Some(min) = minimum {
        if number < min {
            return Err(invalid_request(format!(
                "form field `{field_name}` must be >= {}",
                min.get()
            )));
        }
    }
    if let Some(max) = maximum {
        if number > max {
            return Err(invalid_request(format!(
                "form field `{field_name}` must be <= {}",
                max.get()
            )));
        }
    }
    Ok(())
}

fn matches_text_format(format: UserFormTextFormat, value: &str) -> bool {
    match format {
        UserFormTextFormat::Plain => true,
        UserFormTextFormat::Email => is_valid_email(value),
        UserFormTextFormat::Uri => is_valid_uri(value),
        UserFormTextFormat::Date => is_valid_date(value),
        UserFormTextFormat::DateTime => is_valid_date_time(value),
    }
}

fn is_valid_email(value: &str) -> bool {
    if value
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return false;
    }
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && domain.split('.').all(|label| !label.is_empty())
}

fn is_valid_uri(value: &str) -> bool {
    if value
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return false;
    }
    let Some((scheme, rest)) = value.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
        && !rest.is_empty()
}

fn is_valid_date(value: &str) -> bool {
    if !value.is_ascii() {
        return false;
    }
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        value[0..4].parse::<u32>(),
        value[5..7].parse::<u32>(),
        value[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    if !value[0..4].bytes().all(|b| b.is_ascii_digit())
        || !value[5..7].bytes().all(|b| b.is_ascii_digit())
        || !value[8..10].bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Some(max_day) = days_in_month(year, month) else {
        return false;
    };
    (1..=max_day).contains(&day)
}

fn days_in_month(year: u32, month: u32) -> Option<u32> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => {
            let leap =
                (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
            Some(if leap { 29 } else { 28 })
        }
        _ => None,
    }
}

fn is_valid_date_time(value: &str) -> bool {
    if !value.is_ascii() {
        return false;
    }
    let Some(sep_idx) = value.find(['T', 't']) else {
        return false;
    };
    let (date_part, time_and_tz) = value.split_at(sep_idx);
    if !is_valid_date(date_part) {
        return false;
    }
    let rest = &time_and_tz[1..];
    if rest.len() < 9 {
        return false;
    }
    let (tz_start, valid_tz) = if let Some(stripped) = rest.strip_suffix(['Z', 'z']) {
        (stripped, true)
    } else if rest.len() >= 6 {
        let split = rest.len() - 6;
        let (core, offset) = rest.split_at(split);
        let bytes = offset.as_bytes();
        let valid_offset = matches!(bytes[0], b'+' | b'-')
            && bytes[3] == b':'
            && offset[1..3].bytes().all(|b| b.is_ascii_digit())
            && offset[4..6].bytes().all(|b| b.is_ascii_digit())
            && offset[1..3].parse::<u32>().is_ok_and(|h| h <= 23)
            && offset[4..6].parse::<u32>().is_ok_and(|m| m <= 59);
        (core, valid_offset)
    } else {
        (rest, false)
    };
    if !valid_tz || tz_start.len() < 8 {
        return false;
    }
    let (hms, frac) = match tz_start.split_once('.') {
        Some((hms, frac)) => {
            if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            (hms, true)
        }
        None => (tz_start, true),
    };
    if !frac || hms.len() != 8 || hms.as_bytes()[2] != b':' || hms.as_bytes()[5] != b':' {
        return false;
    }
    let (Ok(hour), Ok(minute), Ok(second)) = (
        hms[0..2].parse::<u32>(),
        hms[3..5].parse::<u32>(),
        hms[6..8].parse::<u32>(),
    ) else {
        return false;
    };
    hms[0..2].bytes().all(|b| b.is_ascii_digit())
        && hms[3..5].bytes().all(|b| b.is_ascii_digit())
        && hms[6..8].bytes().all(|b| b.is_ascii_digit())
        && hour <= 23
        && minute <= 59
        && second <= 60
}

fn invalid_request(message: impl Into<String>) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}
