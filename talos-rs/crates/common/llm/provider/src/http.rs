//! HTTP deadlines and stream diagnostics shared by model connections.
use std::{
    error::Error as _,
    time::{Duration, Instant},
};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::{
    header::HeaderMap, Client, ClientBuilder, IntoUrl, RequestBuilder, Response, StatusCode,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use talos_error::{TalosError, TalosResult};
use talos_types::LlmProtocol;
pub use talos_types::ProviderHttpTimeouts;

/// HTTP clients selected by response mode, independently of the model API dialect.
pub struct ProviderHttpClients {
    response: Client,
    stream: Client,
    timeouts: ProviderHttpTimeouts,
}

impl ProviderHttpClients {
    /// Adapters supply transport options; omitted deadlines use the shared policy.
    pub fn new(
        builder: impl Fn() -> ClientBuilder,
        timeouts: Option<&ProviderHttpTimeouts>,
    ) -> TalosResult<Self> {
        let defaults = ProviderHttpTimeouts::default();
        let timeouts = timeouts.unwrap_or(&defaults);
        timeouts.validate()?;
        let build = |stream: bool| {
            let mut client = builder();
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
    /// Clone the prepared wire request for an adapter that already supports retries.
    pub fn try_clone(&self) -> Option<Self> {
        Some(Self {
            request: self.request.try_clone()?,
            context: self.context,
            timeouts: self.timeouts,
        })
    }

    /// Send once. The adapter still maps non-success HTTP responses and errors.
    pub async fn send(self) -> Result<Response, reqwest::Error> {
        self.send_attempt(1, 1, |_| false).await
    }

    /// Send one attempt without consuming the body. On a rejection, the adapter
    /// reports whether it will retry; this method never performs a retry itself.
    pub async fn send_attempt(
        self,
        attempt: u32,
        max_attempts: u32,
        on_rejection: impl FnOnce(StatusCode) -> bool,
    ) -> Result<Response, reqwest::Error> {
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
                response_secs = timeouts.response_secs,
                stream_idle_secs = timeouts.stream_idle_secs,
                stream_total_secs = timeouts.stream_total_secs,
                "Model HTTP request failed without a response"
            );
        })?;
        let headers_received = Instant::now();
        let status = response.status();
        if status.is_success() {
            response.extensions_mut().insert(ResponseDiagnostics {
                provider: provider.to_owned(),
                model: model.to_owned(),
                protocol,
                started,
                headers_received,
                timeouts: timeouts.clone(),
                attempt,
                max_attempts,
            });
        } else {
            let will_retry = on_rejection(status);
            tracing::warn!(
                event = "http_rejection",
                provider,
                model,
                protocol = protocol.as_str(),
                stream,
                attempt,
                max_attempts,
                will_retry,
                elapsed_ms = headers_received.duration_since(started).as_millis() as u64,
                http_status = status.as_u16(),
                upstream_request_id = crate::error::http_request_id(&response),
                "Model HTTP request rejected"
            );
        }
        Ok(response)
    }
}

#[derive(Clone)]
struct ResponseDiagnostics {
    provider: String,
    model: String,
    protocol: LlmProtocol,
    started: Instant,
    headers_received: Instant,
    timeouts: ProviderHttpTimeouts,
    attempt: u32,
    max_attempts: u32,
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

/// Read a successful non-streaming response as JSON. Report body transport
/// failures without classifying JSON decoding as an HTTP failure.
pub async fn read_model_response_json<T: DeserializeOwned>(
    mut response: Response,
) -> Result<T, reqwest::Error> {
    let diagnostics = response.extensions_mut().remove::<ResponseDiagnostics>();
    let status = response.status().as_u16();
    let request_id = crate::error::http_request_id(&response).map(str::to_owned);
    response.json().await.inspect_err(|error| {
        let Some(context) = &diagnostics else { return };
        // reqwest classifies both a failed body read and a JSON parse as
        // Decode. Only the latter has serde_json as its immediate source.
        if error.source().is_some_and(|source| source.is::<serde_json::Error>()) {
            return;
        }
        tracing::warn!(
            event = "response_body_failure", phase = "body",
            provider = %context.provider, model = %context.model,
            protocol = context.protocol.as_str(), stream = false,
            attempt = context.attempt, max_attempts = context.max_attempts, will_retry = false,
            http_status = status, upstream_request_id = request_id.as_deref(),
            elapsed_ms = context.started.elapsed().as_millis() as u64,
            response_headers_ms = context.headers_received.duration_since(context.started).as_millis() as u64,
            failure = transport_failure(error), is_connect = error.is_connect(),
            response_secs = context.timeouts.response_secs,
            "Model HTTP response body failed"
        );
    })
}

/// Observe HTTP byte delivery before SSE decoding without changing stream behavior.
pub(crate) fn response_bytes_stream(
    mut response: reqwest::Response,
) -> impl Stream<Item = Result<Bytes, reqwest::Error>> {
    let diagnostics = response.extensions_mut().remove::<ResponseDiagnostics>();
    let status = response.status().as_u16();
    let request_id = crate::error::http_request_id(&response).map(str::to_owned);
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
                    protocol = context.protocol.as_str(), stream = true,
                    attempt = context.attempt, max_attempts = context.max_attempts, will_retry = false,
                    http_status = status, upstream_request_id = request_id.as_deref(),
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
