//! Propagate exact advertised model and reasoning IDs without guessing vendor policy.

use agent_client_protocol::{v1, v2};
use talos_types::{ModelSelection, ReasoningEffort};

/// Explicit native choices survive reconnects until the product selection changes.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SelectionState {
    pub(crate) last_selection: Option<ModelSelection>,
    pub(crate) model_override: bool,
    pub(crate) reasoning_override: bool,
}

impl SelectionState {
    pub(crate) fn reconcile(&mut self, selection: &ModelSelection) {
        if self
            .last_selection
            .as_ref()
            .is_some_and(|previous| previous != selection)
        {
            self.model_override = false;
            self.reasoning_override = false;
        }
        self.last_selection = Some(selection.clone());
    }

    pub(crate) fn protect(&mut self, category: Option<&v2::schema::SessionConfigOptionCategory>) {
        match category {
            Some(v2::schema::SessionConfigOptionCategory::Model) => self.model_override = true,
            Some(v2::schema::SessionConfigOptionCategory::ThoughtLevel) => {
                self.reasoning_override = true
            }
            _ => {}
        }
    }
}

/// Choose one change; callers must replace options with the response before choosing another.
/// Mode values have no standardized permission meaning and are deliberately not inferred.
pub(crate) fn v1_next(
    session_id: &v1::schema::SessionId,
    options: &[v1::schema::SessionConfigOption],
    selection: &ModelSelection,
) -> Option<v1::schema::SetSessionConfigOptionRequest> {
    use v1::schema::{SessionConfigKind, SessionConfigOptionCategory as Category};
    let model = single(
        options
            .iter()
            .filter(|option| option.category == Some(Category::Model)),
    )?;
    let SessionConfigKind::Select(select) = &model.kind else {
        return None;
    };
    let wanted = &selection.model_ref.id;
    if !v1_contains(&select.options, wanted) {
        return None;
    }
    let (option, wanted) = if select.current_value.0.as_ref() != wanted {
        (model, wanted.as_str())
    } else {
        let wanted = effort_id(selection.reasoning_effort?);
        let option = single(
            options
                .iter()
                .filter(|option| option.category == Some(Category::ThoughtLevel)),
        )?;
        let SessionConfigKind::Select(select) = &option.kind else {
            return None;
        };
        if select.current_value.0.as_ref() == wanted || !v1_contains(&select.options, wanted) {
            return None;
        }
        (option, wanted)
    };
    Some(v1::schema::SetSessionConfigOptionRequest::new(
        session_id.clone(),
        option.id.clone(),
        v1::schema::SessionConfigOptionValue::ValueId {
            value: wanted.to_owned().into(),
        },
    ))
}

/// Choose a v2 change with the same exact-ID and model-before-reasoning rules as v1.
pub(crate) fn v2_next(
    session_id: &v2::schema::SessionId,
    options: &[v2::schema::SessionConfigOption],
    selection: &ModelSelection,
) -> Option<v2::schema::SetSessionConfigOptionRequest> {
    use v2::schema::{SessionConfigKind, SessionConfigOptionCategory as Category};
    let model = single(
        options
            .iter()
            .filter(|option| option.category == Some(Category::Model)),
    )?;
    let SessionConfigKind::Select(select) = &model.kind else {
        return None;
    };
    let wanted = &selection.model_ref.id;
    if !v2_contains(&select.options, wanted) {
        return None;
    }
    let (option, wanted) = if select.current_value.0.as_ref() != wanted {
        (model, wanted.as_str())
    } else {
        let wanted = effort_id(selection.reasoning_effort?);
        let option = single(
            options
                .iter()
                .filter(|option| option.category == Some(Category::ThoughtLevel)),
        )?;
        let SessionConfigKind::Select(select) = &option.kind else {
            return None;
        };
        if select.current_value.0.as_ref() == wanted || !v2_contains(&select.options, wanted) {
            return None;
        }
        (option, wanted)
    };
    Some(v2::schema::SetSessionConfigOptionRequest::new(
        session_id.clone(),
        option.config_id.clone(),
        v2::schema::SessionConfigOptionValue::Id {
            value: wanted.into(),
        },
    ))
}

fn v1_contains(options: &v1::schema::SessionConfigSelectOptions, wanted: &str) -> bool {
    use v1::schema::SessionConfigSelectOptions;
    match options {
        SessionConfigSelectOptions::Ungrouped(options) => options
            .iter()
            .any(|option| option.value.0.as_ref() == wanted),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| &group.options)
            .any(|option| option.value.0.as_ref() == wanted),
        _ => false,
    }
}

fn v2_contains(options: &v2::schema::SessionConfigSelectOptions, wanted: &str) -> bool {
    use v2::schema::SessionConfigSelectOptions;
    match options {
        SessionConfigSelectOptions::Ungrouped(options) => options
            .iter()
            .any(|option| option.value.0.as_ref() == wanted),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| &group.options)
            .any(|option| option.value.0.as_ref() == wanted),
        _ => false,
    }
}

fn single<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

fn effort_id(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Light => "light",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::XHigh => "xhigh",
        ReasoningEffort::Max => "max",
    }
}

#[cfg(test)]
#[path = "configuration_tests.rs"]
mod tests;
