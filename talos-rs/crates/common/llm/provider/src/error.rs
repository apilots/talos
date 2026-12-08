use sha2::{Digest, Sha256};
use talos_error::{ErrorCode, TalosError};

/// Map an upstream HTTP rejection without retaining its response body or URL.
/// Provider credentials are server configuration, not the requesting user's identity.
fn http_response_error(provider: &'static str, response: &reqwest::Response) -> TalosError {
    let status = response.status().as_u16();
    let (code, reason) = match status {
        401 | 403 => (
            ErrorCode::ProviderUnavailable,
            "the provider rejected its configured credentials or access",
        ),
        404 => (
            ErrorCode::ProviderUnavailable,
            "the configured endpoint or model was not found",
        ),
        408 | 504 => (ErrorCode::Timeout, "the provider request timed out"),
        429 => (
            ErrorCode::UsageLimitExceeded,
            "the provider rate or usage limit was exceeded",
        ),
        500 | 502 | 503 | 529 => (
            ErrorCode::ProviderUnavailable,
            "the provider is temporarily unavailable",
        ),
        _ => (
            ErrorCode::InternalError,
            "the provider rejected the model request; response details were withheld",
        ),
    };
    let message = format!("{provider} request failed (HTTP {status}): {reason}.");
    TalosError::new(code, message)
}

/// Only protocol identifiers carry semantic rejection meaning, never remote text.
fn upstream_rejection(error_type: &str) -> Option<(ErrorCode, &'static str)> {
    Some(match error_type {
        "rate_limit_error" | "rate_limit_exceeded" => (
            ErrorCode::UsageLimitExceeded,
            "the provider rate limit was exceeded",
        ),
        "insufficient_quota" => (
            ErrorCode::UsageLimitExceeded,
            "the provider quota or credits were exhausted; check billing and usage limits",
        ),
        "overloaded_error" | "server_overloaded" => {
            (ErrorCode::ProviderUnavailable, "the provider is overloaded")
        }
        "context_length_exceeded" => (
            ErrorCode::ContextWindowExceeded,
            "the context window was exceeded",
        ),
        "authentication_error" | "invalid_api_key" => (
            ErrorCode::ProviderUnavailable,
            "the provider rejected its configured credentials",
        ),
        _ => return None,
    })
}

pub(crate) fn select_upstream_error<'a>(
    values: impl IntoIterator<Item = Option<&'a str>>,
) -> Option<&'a str> {
    let values: Vec<&str> = values.into_iter().flatten().collect();
    values
        .iter()
        .copied()
        .find(|value| *value == "insufficient_quota")
        .or_else(|| {
            values
                .iter()
                .copied()
                .find(|value| upstream_rejection(value).is_some())
        })
        .or_else(|| values.first().copied())
}

/// Project recognized upstream stream codes, excluding arbitrary remote messages.
#[track_caller]
pub(crate) fn stream_response_error(
    code: Option<&str>,
    kind: Option<&str>,
    message: Option<&str>,
) -> TalosError {
    let error_type = select_upstream_error([code, kind]);
    let error = match error_type.and_then(upstream_rejection) {
        Some((code, reason)) => {
            TalosError::new(code, format!("The model response failed because {reason}."))
        }
        None => TalosError::internal("The provider reported a model response failure."),
    };
    let error = match error_type {
        Some(code) => error.context(format_args!("upstream_code={}", safe_upstream_code(code))),
        None => error,
    };
    let detail = provider_detail(code, kind, message);
    match detail {
        Some(detail) => error.with_public_detail(&detail),
        None => error,
    }
}

pub(crate) fn stream_event_error(event: &serde_json::Value, context: &str) -> Option<TalosError> {
    let upstream = event
        .get("error")
        .filter(|value| !value.is_null())
        .or_else(|| {
            (event.get("type").and_then(serde_json::Value::as_str) == Some("error"))
                .then_some(event)
        })?;
    Some(
        stream_response_error(
            upstream.get("code").and_then(serde_json::Value::as_str),
            upstream
                .get("type")
                .and_then(serde_json::Value::as_str)
                .filter(|kind| *kind != "error"),
            upstream
                .get("message")
                .and_then(serde_json::Value::as_str)
                .or_else(|| upstream.as_str()),
        )
        .context("upstream_event=error")
        .context(context),
    )
}

fn provider_detail(
    code: Option<&str>,
    kind: Option<&str>,
    message: Option<&str>,
) -> Option<String> {
    let fields = [("Type", kind), ("Code", code), ("Message", message)];
    let parts: Vec<String> = fields
        .into_iter()
        .filter_map(|(label, value)| value.map(|value| format!("{label}: {value}")))
        .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

pub(crate) fn safe_upstream_code(code: &str) -> &str {
    match code {
        "rate_limit_error"
        | "rate_limit_exceeded"
        | "overloaded_error"
        | "server_overloaded"
        | "context_length_exceeded"
        | "authentication_error"
        | "invalid_api_key"
        | "server_error"
        | "invalid_prompt"
        | "invalid_request_error"
        | "insufficient_quota"
        | "model_not_found" => code,
        _ => "unrecognized",
    }
}

/// Preserve dependency timeout classification without leaking the request URL.
#[track_caller]
pub fn transport_error(operation: impl std::fmt::Display, error: reqwest::Error) -> TalosError {
    let (code, reason) = if error.is_timeout() {
        (ErrorCode::Timeout, "timed out")
    } else {
        (
            ErrorCode::InternalError,
            "failed; technical details were withheld",
        )
    };
    let error = error.without_url();
    let detail = error.to_string();
    TalosError::from_source(code, format!("{operation} {reason}."), error)
        .with_public_detail(&detail)
}

/// Hash a bounded upstream correlation ID for private diagnostics.
pub(crate) fn http_request_id(response: &reqwest::Response) -> Option<String> {
    ["x-request-id", "request-id", "x-ds-trace-id"]
        .into_iter()
        .find_map(|name| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .filter(|value| {
                    !value.is_empty()
                        && value.len() <= 128
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                })
        })
        .map(|id| format!("{:x}", Sha256::digest(id.as_bytes())))
}

/// Consume only a bounded rejection envelope. Arbitrary remote text is discarded.
pub(crate) async fn http_rejection_error(
    provider: &'static str,
    mut response: reqwest::Response,
    buffered_body: Option<Vec<u8>>,
) -> TalosError {
    let mut error = http_response_error(provider, &response);
    let request_id = http_request_id(&response);
    let bytes = match buffered_body {
        Some(bytes) => Some(bytes),
        None => read_rejection_body(&mut response).await,
    };
    if let Some(body) = bytes
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
    {
        if let Some(envelope) = body.get("error") {
            let code = envelope.get("code").and_then(serde_json::Value::as_str);
            let kind = envelope.get("type").and_then(serde_json::Value::as_str);
            // These are protocol identifiers, never arbitrary provider messages.
            let recognized = select_upstream_error([code, kind]).and_then(upstream_rejection);
            if let Some((code, reason)) = recognized {
                let status = response.status().as_u16();
                error = TalosError::new(
                    code,
                    format!("{provider} request failed (HTTP {status}): {reason}."),
                );
            }
            if let Some(code) = code {
                error = error.context(format_args!("upstream_code={}", safe_upstream_code(code)));
            }
            if let Some(kind) = kind {
                error = error.context(format_args!("upstream_type={}", safe_upstream_code(kind)));
            }
            let message = envelope
                .get("message")
                .and_then(serde_json::Value::as_str)
                .or_else(|| envelope.as_str());
            let detail = provider_detail(code, kind, message);
            if let Some(detail) = detail {
                error = error.with_public_detail(&detail);
            }
            for (name, value) in [("code", code), ("type", kind)] {
                if let Some(value) = value.filter(|value| {
                    matches!(
                        *value,
                        "BadRequestError"
                            | "Bad Request"
                            | "invalid_request_error"
                            | "invalid_request"
                            | "unsupported_parameter"
                            | "invalid_parameter"
                    )
                }) {
                    error = error.context(format!("upstream_{name}={value}"));
                }
            }
            if let Some(param) = envelope
                .get("param")
                .and_then(serde_json::Value::as_str)
                .filter(|value| {
                    matches!(
                        *value,
                        "reasoning_effort"
                            | "reasoning.effort"
                            | "max_tokens"
                            | "max_completion_tokens"
                            | "messages"
                            | "model"
                            | "tools"
                            | "chat_template_kwargs"
                    )
                })
            {
                error = error.context(format!("upstream_param={param}"));
            }
        } else {
            let detail = body
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| body.to_string());
            error = error.with_public_detail(&detail);
        }
    } else if let Some(bytes) = bytes.as_deref() {
        let detail = String::from_utf8_lossy(bytes);
        if !detail.trim_start().starts_with(['{', '[']) {
            error = error.with_public_detail(&detail);
        }
    }
    if let Some(request_id) = request_id {
        error = error.context(format!("upstream_request_id_sha256={request_id}"));
    }
    error
}

pub(crate) async fn read_rejection_body(response: &mut reqwest::Response) -> Option<Vec<u8>> {
    let read = async {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            let remaining = 8192 - bytes.len();
            bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            if bytes.len() == 8192 {
                break;
            }
        }
        Some(bytes)
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), read)
        .await
        .ok()
        .flatten()
}
