use serde_json::Value;
use std::borrow::Cow;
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
            "the provider rejected the request under its credit or spending limits",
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

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum UpstreamClass {
    Quota,
    RateLimit,
    Overload,
    ContextWindow,
    Auth,
    #[default]
    Other,
}

impl UpstreamClass {
    fn from_identifier(value: &str) -> Self {
        match value {
            "insufficient_quota"
            | "quota_exceeded"
            | "billing_not_active"
            | "api_key_spend_limit_exceeded"
            | "insufficient_balance"
            | "insufficient_credits" => Self::Quota,
            "rate_limit_error" | "rate_limit_exceeded" => Self::RateLimit,
            "overloaded_error" | "server_overloaded" => Self::Overload,
            "context_length_exceeded" => Self::ContextWindow,
            "authentication_error" | "invalid_api_key" => Self::Auth,
            _ => Self::Other,
        }
    }

    fn explanation(self) -> Option<(ErrorCode, &'static str)> {
        Some(match self {
            Self::Quota => (
                ErrorCode::UsageLimitExceeded,
                "the provider quota or credits were exhausted; check billing and usage limits",
            ),
            Self::RateLimit => (
                ErrorCode::UsageLimitExceeded,
                "the provider rate limit was exceeded",
            ),
            Self::Overload => (ErrorCode::ProviderUnavailable, "the provider is overloaded"),
            Self::ContextWindow => (
                ErrorCode::ContextWindowExceeded,
                "the context window was exceeded",
            ),
            Self::Auth => (
                ErrorCode::ProviderUnavailable,
                "the provider rejected its configured credentials",
            ),
            Self::Other => return None,
        })
    }
}

#[derive(Default)]
pub(crate) struct UpstreamError<'a> {
    code: Option<Cow<'a, str>>,
    kind: Option<&'a str>,
    message: Option<&'a str>,
    param: Option<&'a str>,
}

impl<'a> UpstreamError<'a> {
    pub(crate) fn nested(value: &'a Value) -> Option<&'a Value> {
        value.get("error").filter(|error| !error.is_null())
    }

    pub(crate) fn parse(value: &'a Value) -> Self {
        let code = match &value["code"] {
            Value::String(code) => Some(Cow::Borrowed(code.as_str())),
            Value::Number(code) => Some(Cow::Owned(code.to_string())),
            _ => None,
        };
        Self {
            code,
            kind: value["type"].as_str().filter(|kind| *kind != "error"),
            message: value["message"].as_str().or_else(|| value.as_str()),
            param: value["param"].as_str(),
        }
    }

    pub(crate) fn without_kind(mut self) -> Self {
        self.kind = None;
        self
    }

    fn classified_id(&self) -> Option<(&str, UpstreamClass)> {
        [self.code.as_deref(), self.kind]
            .into_iter()
            .flatten()
            .map(|value| (value, UpstreamClass::from_identifier(value)))
            .min_by_key(|(_, class)| match class {
                UpstreamClass::Quota => 0,
                UpstreamClass::Other => 2,
                _ => 1,
            })
    }

    pub(crate) fn class(&self) -> UpstreamClass {
        self.classified_id()
            .map_or(UpstreamClass::Other, |(_, class)| class)
    }

    pub(crate) fn rank(&self) -> u8 {
        match self.class() {
            UpstreamClass::Quota => 0,
            UpstreamClass::Other if self.code.is_some() || self.kind.is_some() => 2,
            UpstreamClass::Other if self.message.is_some() => 3,
            UpstreamClass::Other => 4,
            _ => 1,
        }
    }

    fn with_detail(&self, error: TalosError) -> TalosError {
        let fields = [
            ("Type", self.kind),
            ("Code", self.code.as_deref()),
            ("Message", self.message),
        ];
        let detail = fields
            .into_iter()
            .filter_map(|(label, value)| value.map(|value| format!("{label}: {value}")))
            .collect::<Vec<_>>()
            .join("; ");
        error.with_public_detail(&detail)
    }

    pub(crate) fn response_failure(&self) -> TalosError {
        let error = self.class().explanation().map_or_else(
            || TalosError::internal("The provider reported a model response failure."),
            |(code, reason)| {
                TalosError::new(code, format!("The model response failed because {reason}."))
            },
        );
        let error = match self.classified_id() {
            Some((code, _)) => {
                error.context(format_args!("upstream_code={}", safe_upstream_code(code)))
            }
            None => error,
        };
        self.with_detail(error)
    }
}

pub(crate) fn stream_event_error(event: &Value, context: &str) -> Option<TalosError> {
    if UpstreamError::nested(event).is_none() && event["type"] != "error" {
        return None;
    }
    Some(
        UpstreamError::parse(UpstreamError::nested(event).unwrap_or(event))
            .response_failure()
            .context("upstream_event=error")
            .context(context),
    )
}

fn safe_upstream_code(code: &str) -> &str {
    match code {
        value if UpstreamClass::from_identifier(value) != UpstreamClass::Other => value,
        "server_error"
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

/// Keep a bounded original ID in private diagnostics, unless disabled at the source.
pub(crate) fn http_request_id(response: &reqwest::Response) -> Option<&str> {
    if std::env::var_os("TALOS_LOG_UPSTREAM_REQUEST_ID").as_deref()
        == Some(std::ffi::OsStr::new("0"))
    {
        return None;
    }
    ["x-request-id", "request-id", "x-ds-trace-id"]
        .into_iter()
        .find_map(|name| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .filter(|value| {
                    !value.is_empty()
                        && !value.starts_with("sk-")
                        && value.len() <= 128
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                })
        })
}

/// Expose explicit structured error fields, never arbitrary bodies or HTML.
pub(crate) fn http_rejection_error(
    provider: &'static str,
    response: &reqwest::Response,
    upstream: &UpstreamError<'_>,
    class: UpstreamClass,
) -> TalosError {
    let status = response.status().as_u16();
    let mut error = match class.explanation().filter(|_| status != 402) {
        Some((code, reason)) => TalosError::new(
            code,
            format!("{provider} request failed (HTTP {status}): {reason}."),
        ),
        None => http_response_error(provider, response),
    };
    for (name, value) in [("code", upstream.code.as_deref()), ("type", upstream.kind)] {
        if let Some(value) = value {
            error = error.context(format_args!(
                "upstream_{name}={}",
                safe_upstream_code(value)
            ));
        }
    }
    if let Some(param) = upstream.param.filter(|value| {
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
    if let Some(request_id) = http_request_id(response) {
        error = error.context(format_args!("upstream_request_id={request_id}"));
    }
    upstream.with_detail(error)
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
