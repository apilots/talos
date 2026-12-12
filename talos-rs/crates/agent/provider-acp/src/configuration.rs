//! Apply the standard model selection through ACP's typed configuration options.

use agent_client_protocol::v2::schema::{
    self, SessionConfigKind, SessionConfigOptionCategory, SessionConfigSelectOptions,
};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{ModelSelection, ReasoningEffort};

pub(crate) fn model_request(
    session_id: &schema::SessionId,
    options: &[schema::SessionConfigOption],
    selection: &ModelSelection,
) -> AgentResult<Option<schema::SetSessionConfigOptionRequest>> {
    select_request(
        session_id,
        options,
        SessionConfigOptionCategory::Model,
        &selection.model_ref.id,
    )
}

pub(crate) fn reasoning_request(
    session_id: &schema::SessionId,
    options: &[schema::SessionConfigOption],
    selection: &ModelSelection,
) -> AgentResult<Option<schema::SetSessionConfigOptionRequest>> {
    let Some(effort) = selection.reasoning_effort else {
        return Ok(None);
    };
    let value = match effort {
        ReasoningEffort::Light => "light",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::XHigh => "xhigh",
        ReasoningEffort::Max => "max",
    };
    select_request(
        session_id,
        options,
        SessionConfigOptionCategory::ThoughtLevel,
        value,
    )
}

fn select_request(
    session_id: &schema::SessionId,
    options: &[schema::SessionConfigOption],
    category: SessionConfigOptionCategory,
    value: &str,
) -> AgentResult<Option<schema::SetSessionConfigOptionRequest>> {
    let mut matches = options
        .iter()
        .filter(|option| option.category.as_ref() == Some(&category));
    let option = matches.next().ok_or_else(|| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            format!("This ACP Provider cannot map {category:?} selection without an explicit semantic category"),
        )
    })?;
    if matches.next().is_some() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("ACP Agent advertises ambiguous {category:?} selectors"),
        ));
    }
    let SessionConfigKind::Select(select) = &option.kind else {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("ACP {category:?} selector does not accept an ID value"),
        ));
    };
    let advertised = match &select.options {
        SessionConfigSelectOptions::Ungrouped(choices) => choices
            .iter()
            .filter(|choice| choice.value.0.as_ref() == value)
            .count(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| &group.options)
            .filter(|choice| choice.value.0.as_ref() == value)
            .count(),
        _ => 0,
    };
    if advertised != 1 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("ACP {category:?} selector does not uniquely advertise `{value}`"),
        ));
    }
    if select.current_value.0.as_ref() == value {
        return Ok(None);
    }
    Ok(Some(schema::SetSessionConfigOptionRequest::new(
        session_id.clone(),
        option.config_id.clone(),
        schema::SessionConfigOptionValue::Id {
            value: value.into(),
        },
    )))
}

#[cfg(test)]
#[path = "configuration_tests.rs"]
mod tests;
