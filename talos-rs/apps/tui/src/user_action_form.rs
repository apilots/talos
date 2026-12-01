use super::*;
use talos_sdk::{
    ExternalFormFieldKind as Kind, ExternalFormParams, ExternalFormResponse,
    ExternalFormValue as Value,
};

impl PendingActionState {
    pub(super) fn confirm_form(
        &mut self,
        params: &ExternalFormParams,
    ) -> Option<UserActionResponse> {
        let Some(field) = params.fields.get(self.selected) else {
            let response = match self.selected.saturating_sub(params.fields.len()) {
                0 => ExternalFormResponse::Accept {
                    content: self.form_values.clone(),
                },
                1 => ExternalFormResponse::Decline,
                _ => ExternalFormResponse::Cancelled,
            };
            if params.validate_response(&response).is_err() {
                self.error = Some("Review the required fields and their allowed values.".into());
                return None;
            }
            return Some(UserActionResponse::ExternalForm(response));
        };
        if let Kind::Boolean { .. } = &field.kind {
            let value = !matches!(
                self.form_values.get(&field.name),
                Some(Value::Boolean(true))
            );
            self.form_values
                .insert(field.name.clone(), Value::Boolean(value));
            return None;
        }
        let choices = choices(&field.kind);
        if !self.editing_other {
            self.editing_other = true;
            self.form_choice = 0;
            self.other_input = self
                .form_values
                .get(&field.name)
                .map(display_value)
                .unwrap_or_default();
            return None;
        }
        if let Kind::MultiSelect { .. } = &field.kind {
            if let Some((value, _)) = choices.get(self.form_choice) {
                let entry = self
                    .form_values
                    .entry(field.name.clone())
                    .or_insert_with(|| Value::MultiSelect(Vec::new()));
                if let Value::MultiSelect(values) = entry {
                    if let Some(index) = values.iter().position(|item| item == value) {
                        values.remove(index);
                    } else {
                        values.push(value.clone());
                    }
                }
                return None;
            }
            self.editing_other = false;
            return None;
        }
        let value = if !choices.is_empty() {
            choices
                .get(self.form_choice)
                .map(|(value, _)| Value::String(value.clone()))
        } else {
            match &field.kind {
                Kind::String { .. } => Some(Value::String(self.other_input.clone())),
                Kind::Number { .. } => self
                    .other_input
                    .parse::<serde_json::Number>()
                    .ok()
                    .map(Value::Number),
                Kind::Integer { .. } => self.other_input.parse::<i64>().ok().map(Value::Integer),
                Kind::Boolean { .. } | Kind::MultiSelect { .. } => None,
            }
        };
        if let Some(value) = value.filter(|value| field.kind.validate_value(value).is_ok()) {
            self.form_values.insert(field.name.clone(), value);
            self.editing_other = false;
            self.error = None;
        } else {
            self.error = Some("Enter a value that satisfies this field's constraints.".into());
        }
        None
    }
}

pub(super) fn move_choice(state: &mut PendingActionState, direction: i32) {
    let UserActionParams::ExternalForm(params) = &state.action.params else {
        return;
    };
    let Some(field) = params.fields.get(state.selected) else {
        return;
    };
    let count =
        choices(&field.kind).len() + usize::from(matches!(field.kind, Kind::MultiSelect { .. }));
    if count == 0 {
        return;
    }
    state.form_choice = if direction < 0 {
        state.form_choice.saturating_sub(1)
    } else {
        (state.form_choice + 1).min(count - 1)
    };
}

pub(super) fn lines(state: &PendingActionState, params: &ExternalFormParams) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(params.message.clone())];
    for (index, field) in params.fields.iter().enumerate() {
        let title = field.title.as_deref().unwrap_or(&field.name);
        let value = state
            .form_values
            .get(&field.name)
            .map(display_value)
            .unwrap_or_else(|| "(unset)".into());
        lines.push(option_line(
            state.selected == index,
            &format!("{title}{}: {value}", if field.required { " *" } else { "" }),
            field.description.as_deref().unwrap_or_default(),
        ));
        if state.selected == index && state.editing_other {
            let options = choices(&field.kind);
            if options.is_empty() {
                lines.push(Line::from(format!("> {}", state.other_input)));
            }
            for (choice, (value, label)) in options.iter().enumerate() {
                let selected = matches!(state.form_values.get(&field.name), Some(Value::MultiSelect(values)) if values.contains(value));
                lines.push(option_line(
                    state.form_choice == choice,
                    &format!("{} {label}", if selected { "[x]" } else { "[ ]" }),
                    "",
                ));
            }
            if matches!(field.kind, Kind::MultiSelect { .. }) {
                lines.push(option_line(
                    state.form_choice == options.len(),
                    "Done selecting",
                    "",
                ));
            }
        }
    }
    for (index, label) in ["Submit form", "Decline", "Cancel"].iter().enumerate() {
        lines.push(option_line(
            state.selected == params.fields.len() + index,
            label,
            "",
        ));
    }
    lines
}

fn choices(kind: &Kind) -> Vec<(String, String)> {
    match kind {
        Kind::String {
            enum_values,
            one_of,
            ..
        } => match one_of {
            Some(choices) => choices
                .iter()
                .filter(|choice| {
                    enum_values
                        .as_ref()
                        .is_none_or(|values| values.contains(&choice.value))
                })
                .map(|choice| {
                    (
                        choice.value.clone(),
                        choice.title.clone().unwrap_or_else(|| choice.value.clone()),
                    )
                })
                .collect(),
            None => enum_values
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|value| (value.clone(), value.clone()))
                .collect(),
        },
        Kind::MultiSelect { options, .. } => options
            .iter()
            .map(|choice| {
                (
                    choice.value.clone(),
                    choice.title.clone().unwrap_or_else(|| choice.value.clone()),
                )
            })
            .collect(),
        _ => Vec::new(),
    }
}
fn display_value(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        Value::Integer(value) => value.to_string(),
        Value::Boolean(value) => value.to_string(),
        Value::MultiSelect(values) => values.join(", "),
    }
}
