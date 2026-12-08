//! HTTP deadlines and per-attempt diagnostics shared by model connections.
//! These warnings include retried attempts and byte/timing telemetry. They
//! complement the handling owner's terminal error reporting.
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::{
    header::HeaderMap, Client, ClientBuilder, IntoUrl, RequestBuilder, Response, StatusCode,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::error::{http_rejection_error, http_request_id, read_rejection_body, transport_error};
use talos_types::LlmProtocol;
pub use talos_types::ProviderHttpTimeouts;

/// HTTP clients selected by response mode, independently of the model API dialect.
pub struct ProviderHttpClients {
    response: Client,
    stream: Client,
    timeouts: ProviderHttpTimeouts,
}

/// Certificate verification policy for a model provider connection.
#[derive(Debug, Clone, Copy)]
pub enum TlsVerification<'a> {
    Verify,
    Insecure { provider: &'a str },
}

impl<'a> TlsVerification<'a> {
    pub fn for_provider(provider: &'a str, insecure: bool) -> Self {
        if insecure {
            Self::Insecure { provider }
        } else {
            Self::Verify
        }
    }
}

impl ProviderHttpClients {
    /// Adapters supply transport options; omitted deadlines use the shared policy.
    pub fn new(
        builder: impl Fn() -> ClientBuilder,
        timeouts: Option<&ProviderHttpTimeouts>,
        tls_verification: TlsVerification<'_>,
    ) -> TalosResult<Self> {
        let tls_insecure_skip_verify = matches!(tls_verification, TlsVerification::Insecure { .. });
        let defaults = ProviderHttpTimeouts::default();
        let timeouts = timeouts.unwrap_or(&defaults);
        timeouts.validate()?;
        let build = |stream: bool| {
            let mut client = builder()
                .danger_accept_invalid_certs(tls_insecure_skip_verify)
                .danger_accept_invalid_hostnames(tls_insecure_skip_verify);
            client = client
                .connect_timeout(Duration::from_secs(timeouts.connect_secs))
                .timeout(Duration::from_secs(if stream {
                    timeouts.stream_total_secs
                } else {
                    timeouts.response_secs
                }));
            if stream {
                client = client.read_timeout(Duration::from_secs(timeouts.stream_idle_secs));
            }
            client.build().map_err(|error| {
                TalosError::internal_with_source(
                    "Failed to initialize model HTTP client.",
                    error.without_url(),
                )
            })
        };
        let response = build(false)?;
        let stream = build(true)?;
        if let TlsVerification::Insecure { provider } = tls_verification {
            tracing::warn!(
                provider,
                "TLS certificate and hostname verification disabled for model provider"
            );
        }
        Ok(Self {
            response,
            stream,
            timeouts: timeouts.clone(),
        })
    }

    /// Build a JSON model request using the client for its response mode.
    /// The adapter supplies the final wire identity and retains protocol/error policy.
    pub fn post_json<'a>(
        &'a self,
        url: impl IntoUrl,
        headers: HeaderMap,
        body: &Value,
        context: ModelHttpContext<'a>,
    ) -> ModelHttpRequest<'a> {
        let client = if context.stream {
            &self.stream
        } else {
            &self.response
        };
        ModelHttpRequest {
            request: client.post(url).headers(headers).json(body),
            context,
            timeouts: &self.timeouts,
        }
    }
}

/// Safe diagnostic identity taken from the outgoing model request.
#[derive(Clone, Copy)]
pub struct ModelHttpContext<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub protocol: LlmProtocol,
    pub stream: bool,
}

/// A prepared model request whose send always records HTTP failure diagnostics.
pub struct ModelHttpRequest<'a> {
    request: RequestBuilder,
    context: ModelHttpContext<'a>,
    timeouts: &'a ProviderHttpTimeouts,
}

impl ModelHttpRequest<'_> {
    const MAX_ATTEMPTS: u32 = 6;

    /// The only way to send a model request. Applies the shared 502/503/504
    /// retry policy, then returns the accepted response or the provider's
    /// transport or rejection error. Adapters add context with `map_err`
    /// instead of reimplementing retries or status handling.
    pub async fn send_accepted(self, provider: &'static str) -> TalosResult<ModelHttpResponse> {
        let response = self
            .send()
            .await
            .map_err(|error| transport_error(format_args!("{provider} HTTP request"), error))?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(http_rejection_error(provider, response.response, response.rejection_body).await)
        }
    }

    /// Retry replayable requests on bounded, transient HTTP rejections.
    /// Transport and accepted-response errors propagate without replay.
    async fn send(mut self) -> Result<ModelHttpResponse, reqwest::Error> {
        let mut attempt = 1;
        loop {
            let next = self
                .request
                .try_clone()
                .map(|request| Self { request, ..self });
            let (response, retry_delay) = self.execute(attempt, next.is_some()).await?;
            let Some((next, delay)) = next.zip(retry_delay) else {
                return Ok(response);
            };
            drop(response);
            tokio::time::sleep(delay).await;
            self = next;
            attempt += 1;
        }
    }

    async fn execute(
        self,
        attempt: u32,
        replayable: bool,
    ) -> Result<(ModelHttpResponse, Option<Duration>), reqwest::Error> {
        let max_attempts = Self::MAX_ATTEMPTS;
        let ModelHttpContext {
            provider,
            model,
            protocol,
            stream,
        } = self.context;
        let timeouts = self.timeouts;
        let started = Instant::now();
        let mut response = self.request.send().await.inspect_err(|error| {
            if error.is_builder() {
                return;
            }
            tracing::warn!(
                event = "transport_failure",
                phase = "send",
                provider,
                model,
                protocol = protocol.as_str(),
                stream,
                attempt,
                max_attempts,
                will_retry = false,
                elapsed_ms = started.elapsed().as_millis() as u64,
                failure = transport_failure(error),
                is_connect = error.is_connect(),
                connect_secs = timeouts.connect_secs,
                response_secs = (!stream).then_some(timeouts.response_secs),
                stream_idle_secs = stream.then_some(timeouts.stream_idle_secs),
                stream_total_secs = stream.then_some(timeouts.stream_total_secs),
                "Model HTTP request failed without a response"
            );
        })?;
        let headers_received = Instant::now();
        let status = response.status();
        let mut retry_delay = None;
        let mut rejection_body = None;
        let diagnostics = if status.is_success() {
            Some(ResponseDiagnostics {
                provider: provider.to_owned(),
                model: model.to_owned(),
                protocol,
                stream,
                started,
                headers_received,
                timeouts: timeouts.clone(),
                attempt,
                max_attempts,
            })
        } else {
            if status.as_u16() == 429 {
                rejection_body = read_rejection_body(&mut response).await;
            }
            if replayable && attempt < max_attempts {
                let quota_exhausted = rejection_body
                    .as_deref()
                    .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
                    .is_some_and(|body| {
                        body["error"]["code"] == "insufficient_quota"
                            || body["error"]["type"] == "insufficient_quota"
                    });
                if matches!(status.as_u16(), 429 | 500 | 502..=504 | 529)
                    && !(status.as_u16() == 429
                        && (quota_exhausted
                            || rejection_body
                                .as_ref()
                                .is_none_or(|body| body.len() == 8192)))
                {
                    retry_delay = retry_after(&response);
                }
            }
            tracing::warn!(
                event = "http_rejection",
                provider,
                model,
                protocol = protocol.as_str(),
                stream,
                attempt,
                max_attempts,
                will_retry = retry_delay.is_some(),
                retry_delay_ms = retry_delay.map(|delay| delay.as_millis() as u64),
                elapsed_ms = headers_received.duration_since(started).as_millis() as u64,
                http_status = status.as_u16(),
                upstream_request_id_sha256 = http_request_id(&response).as_deref(),
                "Model HTTP request rejected"
            );
            None
        };
        Ok((
            ModelHttpResponse {
                response,
                diagnostics,
                rejection_body,
            },
            retry_delay,
        ))
    }
}

fn retry_after(response: &Response) -> Option<Duration> {
    const DEFAULT_DELAY: Duration = Duration::from_secs(5);
    const MAX_DELAY: Duration = Duration::from_secs(60);
    match response.headers().get(reqwest::header::RETRY_AFTER) {
        None => Some(DEFAULT_DELAY),
        Some(value) => {
            let value = value.to_str().ok()?;
            let delay = match value.parse::<u64>() {
                Ok(seconds) => Duration::from_secs(seconds),
                Err(_) => httpdate::parse_http_date(value)
                    .ok()?
                    .duration_since(std::time::SystemTime::now())
                    .unwrap_or_default(),
            }
            .max(Duration::from_millis(100));
            (delay <= MAX_DELAY).then_some(delay)
        }
    }
}

#[cfg(test)]
#[path = "http_retry_tests.rs"]
mod retry_tests;

struct ResponseDiagnostics {
    provider: String,
    model: String,
    protocol: LlmProtocol,
    stream: bool,
    started: Instant,
    headers_received: Instant,
    timeouts: ProviderHttpTimeouts,
    attempt: u32,
    max_attempts: u32,
}

impl ResponseDiagnostics {
    fn request_context(&self) -> String {
        format!("provider={} model={}", self.provider, self.model)
    }
}

/// The model transport's response. Consume it as JSON, through a protocol
/// stream decoder, or as an HTTP rejection; no raw response escapes the module.
pub struct ModelHttpResponse {
    response: Response,
    diagnostics: Option<ResponseDiagnostics>,
    rejection_body: Option<Vec<u8>>,
}

impl ModelHttpResponse {
    fn status(&self) -> StatusCode {
        self.response.status()
    }

    /// Safe private diagnostic context for errors raised after decoding.
    pub fn request_context(&self) -> String {
        let mut context = self
            .diagnostics
            .as_ref()
            .map(ResponseDiagnostics::request_context)
            .unwrap_or_default();
        if let Some(request_id) = http_request_id(&self.response) {
            if !context.is_empty() {
                context.push(' ');
            }
            context.push_str(&format!("upstream_request_id_sha256={request_id}"));
        }
        context
    }

    #[cfg(test)]
    pub(crate) fn test_response<T: Into<reqwest::Body>>(response: ::http::Response<T>) -> Self {
        Self {
            response: response.into(),
            diagnostics: None,
            rejection_body: None,
        }
    }
    /// Read the buffered body before decoding JSON so a parse error cannot
    /// be mistaken for an HTTP failure. Keep provider-specific error labels.
    pub async fn json<T: DeserializeOwned>(self, operation: &'static str) -> TalosResult<T> {
        let request_context = self.request_context();
        let Self {
            response,
            diagnostics,
            ..
        } = self;
        let status = response.status().as_u16();
        let request_id = http_request_id(&response);
        let bytes = response.bytes().await.inspect_err(|error| {
            let Some(context) = &diagnostics else { return };
            tracing::warn!(
                event = "response_body_failure", phase = "body",
                provider = %context.provider, model = %context.model,
                protocol = context.protocol.as_str(), stream = context.stream,
                attempt = context.attempt, max_attempts = context.max_attempts, will_retry = false,
                http_status = status, upstream_request_id_sha256 = request_id.as_deref(),
                elapsed_ms = context.started.elapsed().as_millis() as u64,
                response_headers_ms = context.headers_received.duration_since(context.started).as_millis() as u64,
                failure = transport_failure(error), is_connect = error.is_connect(),
                connect_secs = context.timeouts.connect_secs,
                response_secs = (!context.stream).then_some(context.timeouts.response_secs),
                "Model HTTP response body failed"
            );
        }).map_err(|error| transport_error(operation, error))?;
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(envelope) = value.get("error").filter(|value| !value.is_null()) {
                let code = envelope.get("code").and_then(Value::as_str);
                let kind = envelope.get("type").and_then(Value::as_str);
                let message = envelope
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| envelope.as_str());
                if code.is_some() || kind.is_some() || message.is_some() {
                    return Err(crate::error::stream_response_error(code, kind, message)
                        .context("upstream_event=json_error")
                        .context(&request_context));
                }
            }
        }
        serde_json::from_slice(&bytes).map_err(|error| {
            // Retain only safe coordinates and classification, never parser text or its source.
            let failure = TalosError::new(
                ErrorCode::InternalError,
                format!("{operation} failed; technical details were withheld."),
            )
            .context(format_args!(
                "json_category={:?} json_line={} json_column={}",
                error.classify(),
                error.line(),
                error.column(),
            ));
            failure.context(&request_context)
        })
    }
}

fn transport_failure(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connection"
    } else {
        "transport"
    }
}

/// Observe HTTP byte delivery before SSE decoding without changing stream behavior.
pub(crate) fn response_bytes_stream(
    ModelHttpResponse {
        response,
        diagnostics,
        ..
    }: ModelHttpResponse,
) -> impl Stream<Item = Result<Bytes, reqwest::Error>> {
    let status = response.status().as_u16();
    let request_id = http_request_id(&response);
    let mut first_byte = None;
    let mut last_byte = None;
    let mut received_bytes = 0_u64;
    response.bytes_stream().inspect(move |chunk| {
        let Some(context) = &diagnostics else { return };
        let now = Instant::now();
        match chunk {
            Ok(bytes) => {
                if !bytes.is_empty() {
                    first_byte.get_or_insert(now);
                    last_byte = Some(now);
                    received_bytes += bytes.len() as u64;
                }
            }
            Err(error) => {
                let failure = transport_failure(error);
                tracing::warn!(
                    event = "stream_failure", phase = "stream",
                    provider = %context.provider, model = %context.model,
                    protocol = context.protocol.as_str(), stream = context.stream,
                    attempt = context.attempt, max_attempts = context.max_attempts, will_retry = false,
                    http_status = status, upstream_request_id_sha256 = request_id.as_deref(),
                    elapsed_ms = now.duration_since(context.started).as_millis() as u64,
                    response_headers_ms = context.headers_received.duration_since(context.started).as_millis() as u64,
                    first_byte_ms = first_byte.map(|t| t.duration_since(context.started).as_millis() as u64),
                    last_byte_ms = last_byte.map(|t| t.duration_since(context.started).as_millis() as u64),
                    idle_ms = now.duration_since(last_byte.unwrap_or(context.headers_received)).as_millis() as u64,
                    received_bytes, failure, is_connect = error.is_connect(),
                    connect_secs = context.timeouts.connect_secs,
                    stream_idle_secs = context.timeouts.stream_idle_secs,
                    stream_total_secs = context.timeouts.stream_total_secs,
                    "Model HTTP response stream failed"
                );
            }
        }
    })
}

#[cfg(test)]
#[path = "http_tls_tests.rs"]
mod tls_tests;
