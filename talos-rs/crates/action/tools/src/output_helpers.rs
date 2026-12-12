use serde_json::{json, Value};
use talos_types::talos::TalosContentItem;

use super::{
    NextTurnFailurePayload, TalosToolErrorKind, ToolResultEnvelope, ToolResultError,
    ToolResultStatus,
};

pub(super) fn extract_error_message(value: Option<&Value>) -> Option<String> {
    value
        .and_then(|payload| payload.get("error"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

impl ToolResultError {
    pub fn from_message(message: impl AsRef<str>) -> Self {
        let error_kind = TalosToolErrorKind::RuntimeFailure;
        Self {
            message: message.as_ref().trim().to_string(),
            error_kind,
            retryable: is_retryable(error_kind),
            suggested_action: suggested_action_for_error(error_kind).to_string(),
            gate_source: None,
        }
    }

    pub fn next_turn_payload(&self) -> NextTurnFailurePayload {
        NextTurnFailurePayload {
            error_kind: self.error_kind,
            retryable: self.retryable,
            suggested_action: self.suggested_action.clone(),
            strategy: strategy_for_error(self.error_kind).to_string(),
            gate_source: self.gate_source.clone(),
        }
    }
}

impl ToolResultEnvelope {
    pub fn semantic_events(&self) -> Vec<&'static str> {
        match self.status {
            ToolResultStatus::Pending => vec!["tool_use_progress"],
            ToolResultStatus::Success => vec!["tool_use_summary", "tool_use_complete"],
            ToolResultStatus::Rejected => vec!["tool_use_rejected", "tool_use_complete"],
            ToolResultStatus::Failure => vec!["tool_use_error", "tool_use_complete"],
        }
    }

    pub fn next_turn_failure_payload(&self) -> Option<NextTurnFailurePayload> {
        self.error.as_ref().map(|error| error.next_turn_payload())
    }
}

pub(crate) fn structured_error_from_value(value: &Value) -> Option<ToolResultError> {
    let message = value
        .get("error")
        .or_else(|| value.get("message"))?
        .as_str()?
        .to_string();
    let error_kind = value
        .get("error_kind")
        .and_then(|kind| serde_json::from_value::<TalosToolErrorKind>(kind.clone()).ok())
        .unwrap_or(TalosToolErrorKind::RuntimeFailure);
    let retryable = value
        .get("retryable")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| is_retryable(error_kind));
    let suggested_action = value
        .get("suggested_action")
        .and_then(Value::as_str)
        .unwrap_or_else(|| suggested_action_for_error(error_kind))
        .to_string();
    let gate_source = value
        .get("gate_source")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(ToolResultError {
        message,
        error_kind,
        retryable,
        suggested_action,
        gate_source,
    })
}

pub(super) fn is_retryable(kind: TalosToolErrorKind) -> bool {
    matches!(
        kind,
        TalosToolErrorKind::ValidationFailure
            | TalosToolErrorKind::RuntimeFailure
            | TalosToolErrorKind::StaleWriteFailure
    )
}

pub(super) fn status_for_error_kind(kind: TalosToolErrorKind) -> ToolResultStatus {
    match kind {
        TalosToolErrorKind::PermissionRejection
        | TalosToolErrorKind::GovernanceRejection
        | TalosToolErrorKind::DeferredToolUnavailable => ToolResultStatus::Rejected,
        TalosToolErrorKind::ValidationFailure
        | TalosToolErrorKind::StaleWriteFailure
        | TalosToolErrorKind::RuntimeFailure => ToolResultStatus::Failure,
    }
}

pub(super) fn suggested_action_for_error(kind: TalosToolErrorKind) -> &'static str {
    match kind {
        TalosToolErrorKind::ValidationFailure => "fix the arguments and retry",
        TalosToolErrorKind::PermissionRejection | TalosToolErrorKind::GovernanceRejection => {
            "choose a less privileged tool or adjust the configured tool policy"
        }
        TalosToolErrorKind::StaleWriteFailure => "re-read the target file before retrying",
        TalosToolErrorKind::DeferredToolUnavailable => {
            "use ToolSearch or start a new turn to activate the deferred tool"
        }
        TalosToolErrorKind::RuntimeFailure => "narrow scope, retry, or choose a different tool",
    }
}

fn strategy_for_error(kind: TalosToolErrorKind) -> &'static str {
    match kind {
        TalosToolErrorKind::ValidationFailure => "retry",
        TalosToolErrorKind::PermissionRejection | TalosToolErrorKind::GovernanceRejection => {
            "reject"
        }
        TalosToolErrorKind::StaleWriteFailure => "retry",
        TalosToolErrorKind::DeferredToolUnavailable => "replan",
        TalosToolErrorKind::RuntimeFailure => "retry",
    }
}

pub(super) fn canonical_success_content(
    content: &str,
    structured_content: Option<&Value>,
) -> Value {
    structured_content
        .cloned()
        .unwrap_or_else(|| json!({ "result": content }))
}

pub(super) fn build_compact_summary(content: &str, fallback: &str) -> String {
    let compact = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return fallback.to_string();
    }
    let mut chars = compact.chars();
    let preview = chars.by_ref().take(120).collect::<String>();
    if chars.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}

pub(super) fn build_content_items_summary(
    content_items: &[TalosContentItem],
    content: &str,
    fallback: &str,
) -> String {
    let rendered = content_items
        .iter()
        .map(TalosContentItem::display_text)
        .filter(|item| !item.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if rendered.trim().is_empty() {
        build_compact_summary(content, fallback)
    } else {
        build_compact_summary(&rendered, fallback)
    }
}
