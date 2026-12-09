use serde_json::Value;
use sha2::{Digest, Sha256};
use talos_error::{ErrorCode, TalosError};

/// Classify an HTTP status without exposing a response body or URL.
/// Provider credentials are server configuration, not the requesting user's identity.
fn http_response_error(provider: &'static str, response: &reqwest::Response) -> TalosError {
    let status = response.status().as_u16();
    let (code, reason) = match status {
        401 | 403 => (
            ErrorCode::ProviderUnavailable,
            "the provider rejected its configured credentials or access",
        ),
        402 => (
            ErrorCode::UsageLimitExceeded,
            "the provider reported a credit or spending limit; check billing and usage limits",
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
            "the provider rejected the model request",
        ),
    };
    let message = format!("{provider} request failed (HTTP {status}): {reason}.");
    TalosError::new(code, message)
}

pub(crate) fn is_quota_exhausted(code: &str) -> bool {
    matches!(
        code,
        "insufficient_quota"
            | "quota_exceeded"
            | "billing_not_active"
            | "api_key_spend_limit_exceeded"
            | "insufficient_balance"
            | "insufficient_credits"
            | "enforced_spend_limit_reached"
    )
}

/// Only protocol identifiers carry semantic rejection meaning, never remote text.
fn upstream_rejection(error_type: &str) -> Option<(ErrorCode, &'static str)> {
    Some(match error_type {
        "rate_limit_error" | "rate_limit_exceeded" => (
            ErrorCode::UsageLimitExceeded,
            "the provider rate limit was exceeded",
        ),
        code if is_quota_exhausted(code) => (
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
    values
        .into_iter()
        .flatten()
        .min_by_key(|value| match *value {
            value if is_quota_exhausted(value) => 0,
            value if upstream_rejection(value).is_some() => 1,
            _ => 2,
        })
}

/// Classify an upstream failure and include bounded, explicit error fields for the client.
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
        response_envelope_error(upstream)
            .context("upstream_event=error")
            .context(context),
    )
}

pub(crate) fn response_envelope_error(upstream: &Value) -> TalosError {
    stream_response_error(
        upstream_error_code(upstream),
        upstream["type"].as_str().filter(|kind| *kind != "error"),
        upstream["message"].as_str().or_else(|| upstream.as_str()),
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
        value if is_quota_exhausted(value) => value,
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
        | "model_not_found"
        | "BadRequestError"
        | "Bad Request"
        | "invalid_request"
        | "unsupported_parameter"
        | "invalid_parameter" => code,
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
    TalosError::from_source(code, format!("{operation} {reason}."), error.without_url())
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

pub(crate) fn upstream_error_code(upstream: &Value) -> Option<&str> {
    // Claude Messages puts the spend-cap discriminator under details.
    upstream["details"]["error_code"]
        .as_str()
        .filter(|code| is_quota_exhausted(code))
        .or_else(|| upstream["code"].as_str())
}

pub(crate) fn rejection_envelope(body: &Value) -> &Value {
    body.get("error")
        .filter(|value| !value.is_null())
        .unwrap_or(body)
}

/// Expose explicit structured error fields, never arbitrary bodies or HTML.
pub(crate) fn http_rejection_error(
    provider: &'static str,
    response: &reqwest::Response,
    body: Option<&Value>,
) -> TalosError {
    let mut error = http_response_error(provider, response);
    if let Some(body) = body {
        let envelope = rejection_envelope(body);
        let code = upstream_error_code(envelope);
        let kind = envelope["type"].as_str();
        let status = response.status().as_u16();
        let classification = if status == 402 {
            // OpenRouter distinguishes a full in-flight spend budget from depleted credits.
            (envelope["metadata"]["limit_source"].as_str() == Some("openrouter_in_flight_budget"))
                .then_some((
                    ErrorCode::ProviderUnavailable,
                    "the provider's concurrent spending budget is temporarily full",
                ))
        } else {
            select_upstream_error([code, kind]).and_then(upstream_rejection)
        };
        if let Some((code, reason)) = classification {
            error = TalosError::new(
                code,
                format!("{provider} request failed (HTTP {status}): {reason}."),
            );
        }
        for (name, value) in [("code", code), ("type", kind)] {
            if let Some(value) = value {
                error = error.context(format_args!(
                    "upstream_{name}={}",
                    safe_upstream_code(value)
                ));
            }
        }
        if let Some(param) = envelope["param"].as_str().filter(|value| {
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
        }) {
            error = error.context(format_args!("upstream_param={param}"));
        }
        let numeric_code = envelope["code"].as_i64().map(|value| value.to_string());
        if let Some(detail) = provider_detail(
            code.or(numeric_code.as_deref()),
            kind,
            envelope["message"]
                .as_str()
                .or_else(|| body.get("error").and_then(Value::as_str)),
        ) {
            error = error.with_public_detail(&detail);
        }
    }
    if let Some(request_id) = http_request_id(response) {
        error = error.context(format_args!("upstream_request_id_sha256={request_id}"));
    }
    error
}

pub(crate) async fn read_rejection_body(response: &mut reqwest::Response) -> Option<Value> {
    const MAX_BODY_BYTES: usize = 8192;
    let read = async {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            let remaining = MAX_BODY_BYTES - bytes.len();
            if chunk.len() > remaining {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).ok()
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), read)
        .await
        .ok()
        .flatten()
}
