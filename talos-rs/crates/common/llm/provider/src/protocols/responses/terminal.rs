use super::{event_type, item_type, ResponsesContract};
use serde_json::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(super) fn compatible_finish_reason(status: Option<&str>) -> Option<String> {
    match status {
        Some("completed") => Some("stop".to_owned()),
        Some(status) if !status.is_empty() => Some(status.to_owned()),
        _ => None,
    }
}

pub(super) fn official_finish_reason(
    status: Option<&str>,
    error_code: Option<&str>,
    error_type: Option<&str>,
    error_message: Option<&str>,
    incomplete_reason: Option<&str>,
    has_tool_calls: bool,
) -> TalosResult<Option<String>> {
    match status {
        Some("completed") => Ok(Some("stop".to_string())),
        Some("incomplete") if incomplete_reason == Some("max_output_tokens") && !has_tool_calls => {
            Ok(Some("length".to_string()))
        }
        Some("cancelled") => Err(TalosError::new(
            ErrorCode::Cancelled,
            "The provider cancelled the model response.",
        )),
        Some("failed" | "incomplete") => Err(crate::error::stream_response_error(
            error_code.or(incomplete_reason.filter(|_| error_type.is_none())),
            error_type,
            error_message,
        )),
        Some("queued" | "in_progress") => Err(TalosError::internal(
            "The model response has not reached a terminal state.",
        )),
        Some(status) if !status.is_empty() => Ok(Some(status.to_string())),
        _ => Ok(None),
    }
}

pub(super) fn stream_terminal(
    event: &Value,
    has_tool_calls: bool,
    contract: ResponsesContract,
) -> Option<TalosResult<String>> {
    let status = match event_type(event) {
        "response.completed" => "completed",
        "response.failed" | "error" => "failed",
        "response.incomplete" => "incomplete",
        "response.cancelled" => "cancelled",
        _ => return None,
    };
    let response = &event["response"];
    let fields = [
        (event["code"].as_str(), None, event["message"].as_str()),
        error_fields(&event["error"]),
        error_fields(&response["error"]),
    ];
    let selected = crate::error::select_upstream_error(
        fields.iter().flat_map(|(code, kind, _)| [*code, *kind]),
    );
    let (code, kind, message) = fields
        .into_iter()
        .find(|(code, kind, _)| selected.is_some() && (*code == selected || *kind == selected))
        .unwrap_or((None, None, None));
    let error_message = message.or_else(|| fields.iter().find_map(|(_, _, message)| *message));
    let incomplete_reason = response["incomplete_details"]["reason"].as_str();

    if contract == ResponsesContract::Compatible && status != "cancelled" {
        let result = if status == "completed" {
            Ok(compatible_finish_reason(response["status"].as_str())
                .unwrap_or_else(|| "stop".to_owned()))
        } else {
            Err(crate::error::stream_response_error(
                code.or(incomplete_reason.filter(|_| kind.is_none())),
                kind,
                error_message,
            ))
        };
        return Some(
            result
                .map_err(|error| terminal_diagnostics(error, event_type(event), incomplete_reason)),
        );
    }

    let has_tool_calls = has_tool_calls
        || response["output"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item_type(item) == "function_call"));
    Some(
        official_finish_reason(
            Some(status),
            code,
            kind,
            error_message,
            incomplete_reason,
            has_tool_calls,
        )
        .map(|reason| reason.expect("terminal Responses status has a finish reason"))
        .map_err(|error| terminal_diagnostics(error, event_type(event), incomplete_reason)),
    )
}

fn error_fields(value: &Value) -> (Option<&str>, Option<&str>, Option<&str>) {
    (
        crate::error::upstream_error_code(value),
        value["type"].as_str(),
        value["message"].as_str(),
    )
}

fn terminal_diagnostics(
    mut error: TalosError,
    event: &str,
    incomplete_reason: Option<&str>,
) -> TalosError {
    // Only fixed protocol values can reach private logs; upstream text is untrusted.
    error = error.context(format_args!("upstream_event={event}"));
    if let Some(reason) = incomplete_reason {
        let reason = match reason {
            "max_output_tokens" | "content_filter" => reason,
            _ => "unrecognized",
        };
        error = error.context(format_args!("upstream_incomplete_reason={reason}"));
    }
    error
}

pub(super) fn unterminated_stream(request_context: &str) -> TalosError {
    stream_termination_error(request_context, "stream_termination=eof")
}

pub(super) fn premature_done(request_context: &str) -> TalosError {
    stream_termination_error(
        request_context,
        "stream_termination=premature_done_sentinel",
    )
}

fn stream_termination_error(request_context: &str, reason: &'static str) -> TalosError {
    TalosError::internal("The model response stream ended before a terminal event.")
        .context(request_context)
        .context(reason)
}
