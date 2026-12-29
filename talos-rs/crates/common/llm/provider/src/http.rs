//! HTTP deadlines and per-attempt diagnostics shared by model connections.
//! These warnings include retried attempts and byte/timing telemetry. They
//! complement the handling owner's terminal error reporting.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::{header::HeaderMap, Client, ClientBuilder, IntoUrl, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::error::{
    http_rejection_error, http_request_id, read_rejection_body, transport_error, UpstreamClass,
    UpstreamError,
};
use talos_types::LlmProtocol;
pub use talos_types::ProviderHttpTimeouts;

/// Implement builder setters shared by model adapter config structs.
#[macro_export]
macro_rules! impl_http_config_builders {
    ($config:ident $(,)?) => {};
    ($config:ident, base_url $(, $($rest:tt)*)?) => {
        impl $config {
            pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
                self.base_url = url.into();
                self
            }
        }
        $crate::impl_http_config_builders!($config $(, $($rest)*)?);
    };
    ($config:ident, default_model $(, $($rest:tt)*)?) => {
        impl $config {
            pub fn with_default_model(mut self, model: impl Into<String>) -> Self {
                self.default_model = model.into();
                self
            }
        }
        $crate::impl_http_config_builders!($config $(, $($rest)*)?);
    };
    ($config:ident, default_model_option $(, $($rest:tt)*)?) => {
        impl $config {
            pub fn with_default_model(mut self, model: impl Into<String>) -> Self {
                self.default_model = Some(model.into());
                self
            }
        }
        $crate::impl_http_config_builders!($config $(, $($rest)*)?);
    };
    ($config:ident, api_key_option $(, $($rest:tt)*)?) => {
        impl $config {
            pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
                self.api_key = Some(api_key.into());
                self
            }
        }
        $crate::impl_http_config_builders!($config $(, $($rest)*)?);
    };
    ($config:ident, protocol($protocol:ty) $(, $($rest:tt)*)?) => {
        impl $config {
            pub fn with_protocol(mut self, protocol: $protocol) -> Self {
                self.protocol = protocol;
                self
            }
        }
        $crate::impl_http_config_builders!($config $(, $($rest)*)?);
    };
}

pub use crate::impl_http_config_builders;

/// Implement the transport constructor and configuration shared by model adapters.
#[macro_export]
macro_rules! impl_provider_http {
    ($provider:ident, $config:ident, $name:literal, $builder:expr) => {
        impl $config {
            /// Use the shared HTTP policy when no explicit deadlines are supplied.
            pub fn with_http_timeouts(
                mut self,
                timeouts: Option<$crate::ProviderHttpTimeouts>,
            ) -> Self {
                self.http_timeouts = timeouts;
                self
            }

            pub fn with_tls_insecure_skip_verify(mut self, skip: bool) -> Self {
                self.tls_insecure_skip_verify = skip;
                self
            }

            pub fn with_timeout(self, secs: u64) -> Self {
                self.with_http_timeouts(Some($crate::http::provider_http_timeouts_from_secs(secs)))
            }
        }

        impl $provider {
            pub fn new(config: $config) -> Self {
                let clients = $crate::http::ProviderHttpClients::new(
                    $builder,
                    config.http_timeouts.as_ref(),
                    $crate::http::TlsVerification::for_provider(
                        $name,
                        config.tls_insecure_skip_verify,
                    ),
                )
                .expect("Failed to build model HTTP clients");
                Self { config, clients }
            }

            pub fn with_upstream_request_id_logging(mut self, enabled: bool) -> Self {
                self.clients = self.clients.with_upstream_request_id_logging(enabled);
                self
            }
        }
    };
}

/// HTTP clients selected by response mode, independently of the model API dialect.
pub struct ProviderHttpClients {
    response: Client,
    stream: Client,
    timeouts: ProviderHttpTimeouts,
    log_upstream_request_id: bool,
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
            log_upstream_request_id: true,
        })
    }

    /// Apply the caller's diagnostic policy at client construction.
    pub fn with_upstream_request_id_logging(mut self, enabled: bool) -> Self {
        self.log_upstream_request_id = enabled;
        self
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
            tool_definitions: body
                .get("tools")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
            context,
            timeouts: &self.timeouts,
            log_upstream_request_id: self.log_upstream_request_id,
            quota_check: |_| false,
        }
    }

    /// Serialize request parameters, build the JSON request, and send via `send_accepted`.
    pub async fn send_json(
        &self,
        url: impl IntoUrl,
        headers: HeaderMap,
        body: impl Serialize,
        parameters: &BTreeMap<String, Value>,
        context: ModelHttpContext<'_>,
        provider_label: &'static str,
    ) -> TalosResult<ModelHttpResponse> {
        self.send_json_with_quota_check(
            url,
            headers,
            body,
            parameters,
            context,
            provider_label,
            None,
        )
        .await
    }

    /// Serialize request parameters, attach an optional quota classifier, and send via `send_accepted`.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_json_with_quota_check(
        &self,
        url: impl IntoUrl,
        headers: HeaderMap,
        body: impl Serialize,
        parameters: &BTreeMap<String, Value>,
        context: ModelHttpContext<'_>,
        provider_label: &'static str,
        quota_check: Option<fn(&Value) -> bool>,
    ) -> TalosResult<ModelHttpResponse> {
        let payload = crate::serialize_with_parameters(body, parameters)?;
        let mut request = self.post_json(url, headers, &payload, context);
        if let Some(check) = quota_check {
            request = request.with_quota_check(check);
        }
        request.send_accepted(provider_label).await
    }
}

/// Shared timeout construction helper for `*Config::with_timeout(secs)`.
pub fn provider_http_timeouts_from_secs(secs: u64) -> ProviderHttpTimeouts {
    ProviderHttpTimeouts {
        response_secs: secs,
        stream_total_secs: secs,
        ..ProviderHttpTimeouts::default()
    }
}

/// Join `base_url` and `endpoint` without duplicate slashes.
pub fn endpoint_url(base_url: &str, endpoint: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        endpoint.trim_start_matches('/')
    )
}

/// Insert a string header value if valid ASCII/header chars.
pub fn insert_header_value(headers: &mut HeaderMap, name: &'static str, value: impl AsRef<str>) {
    if let Ok(header_value) = reqwest::header::HeaderValue::from_str(value.as_ref()) {
        headers.insert(name, header_value);
    }
}

/// Insert shared Talos client identification headers.
pub fn insert_talos_headers(headers: &mut HeaderMap, pkg_version: &'static str) {
    use reqwest::header;
    headers.insert(header::ACCEPT, header::HeaderValue::from_static("*/*"));
    headers.insert("x-talos-client", header::HeaderValue::from_static("talos"));
    headers.insert(
        "x-talos-version",
        header::HeaderValue::from_static(pkg_version),
    );
    insert_header_value(
        headers,
        header::USER_AGENT.as_str(),
        format!("talos/{pkg_version}"),
    );
}

/// Authentication header convention for outgoing JSON model requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthHeaderMode {
    Bearer,
    XApiKey,
}

/// Client identification header set included on outgoing JSON model requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientHeaders {
    Standard,
    Talos,
}

/// Build JSON + client identification + checked authentication headers.
pub fn build_json_headers(
    auth_mode: AuthHeaderMode,
    api_key: Option<&str>,
    provider_label: &str,
    pkg_version: &'static str,
    client_headers: ClientHeaders,
) -> TalosResult<HeaderMap> {
    use reqwest::header;
    let mut headers = HeaderMap::new();
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        let (name, raw) = match auth_mode {
            AuthHeaderMode::Bearer => (header::AUTHORIZATION, format!("Bearer {key}")),
            AuthHeaderMode::XApiKey => {
                (header::HeaderName::from_static("x-api-key"), key.to_owned())
            }
        };
        let auth = header::HeaderValue::from_str(&raw).map_err(|error| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                format!("{provider_label} API key cannot be encoded as an HTTP header: {error}"),
            )
        })?;
        headers.insert(name, auth);
    }
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    match client_headers {
        ClientHeaders::Standard => insert_header_value(
            &mut headers,
            header::USER_AGENT.as_str(),
            format!("talos/{pkg_version}"),
        ),
        ClientHeaders::Talos => insert_talos_headers(&mut headers, pkg_version),
    }
    Ok(headers)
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
    tool_definitions: usize,
    context: ModelHttpContext<'a>,
    timeouts: &'a ProviderHttpTimeouts,
    log_upstream_request_id: bool,
    quota_check: fn(&Value) -> bool,
}

impl ModelHttpRequest<'_> {
    const MAX_ATTEMPTS: u32 = 6;

    /// Let a native adapter identify quota in its own wire format.
    pub fn with_quota_check(mut self, check: fn(&Value) -> bool) -> Self {
        self.quota_check = check;
        self
    }

    /// Send a model request. Replay transient 5xx or explicitly throttled 429
    /// rejections, never a transport failure or an accepted response.
    pub async fn send_accepted(mut self, label: &'static str) -> TalosResult<ModelHttpResponse> {
        let max_attempts = Self::MAX_ATTEMPTS;
        let mut attempt = 1;
        loop {
            let next = if attempt < max_attempts {
                self.request
                    .try_clone()
                    .map(|request| Self { request, ..self })
            } else {
                None
            };
            let ModelHttpContext {
                provider,
                model,
                protocol,
                stream,
            } = self.context;
            let timeouts = self.timeouts;
            let started = Instant::now();
            let mut response = self
                .request
                .send()
                .await
                .inspect_err(|error| {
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
                })
                .map_err(|error| transport_error(format_args!("{label} HTTP request"), error))?;
            let headers_received = Instant::now();
            let status = response.status().as_u16();
            let request_id = if self.log_upstream_request_id {
                http_request_id(&response).map(str::to_owned)
            } else {
                None
            };
            if response.status().is_success() {
                return Ok(ModelHttpResponse {
                    response,
                    request_id,
                    diagnostics: Some(ResponseDiagnostics {
                        provider: provider.to_owned(),
                        tool_definitions: self.tool_definitions,
                        model: model.to_owned(),
                        protocol,
                        stream,
                        started,
                        headers_received,
                        timeouts: timeouts.clone(),
                        attempt,
                        max_attempts,
                    }),
                });
            }

            let eligible_delay = next.as_ref().and_then(|_| retry_after(&response));
            let retry_5xx = matches!(status, 500 | 502..=504 | 529) && eligible_delay.is_some();
            // A transient server rejection can be replayed without waiting for
            // the error page. Read only to classify a 429 or report a final error.
            let body = if retry_5xx {
                None
            } else {
                read_rejection_body(&mut response).await
            };
            let upstream = body
                .as_ref()
                .map(|value| UpstreamError::parse(UpstreamError::nested(value).unwrap_or(value)))
                .unwrap_or_default();
            let class = if body.as_ref().is_some_and(self.quota_check) {
                UpstreamClass::Quota
            } else {
                upstream.class()
            };
            let retry_delay = eligible_delay
                .filter(|_| retry_5xx || (status == 429 && class == UpstreamClass::RateLimit));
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
                http_status = status,
                upstream_request_id = request_id.as_deref(),
                "Model HTTP request rejected"
            );
            if let Some((next, delay)) = next.zip(retry_delay) {
                drop(response);
                tokio::time::sleep(delay).await;
                self = next;
                attempt += 1;
            } else {
                return Err(http_rejection_error(
                    label,
                    status,
                    &upstream,
                    class,
                    request_id.as_deref(),
                ));
            }
        }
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
    tool_definitions: usize,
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
    request_id: Option<String>,
    diagnostics: Option<ResponseDiagnostics>,
}

impl ModelHttpResponse {
    pub(crate) fn tool_definition_count(&self) -> usize {
        self.diagnostics.as_ref().map_or(0, |d| d.tool_definitions)
    }

    /// Safe private diagnostic context for errors raised after decoding.
    pub fn request_context(&self) -> String {
        let mut context = self
            .diagnostics
            .as_ref()
            .map(ResponseDiagnostics::request_context)
            .unwrap_or_default();
        if let Some(request_id) = &self.request_id {
            if !context.is_empty() {
                context.push(' ');
            }
            context.push_str(&format!("upstream_request_id={request_id}"));
        }
        context
    }

    #[cfg(test)]
    pub(crate) fn test_response<T: Into<reqwest::Body>>(response: ::http::Response<T>) -> Self {
        let response = Response::from(response);
        let request_id = http_request_id(&response).map(str::to_owned);
        Self {
            response,
            request_id,
            diagnostics: None,
        }
    }
    /// Read the buffered body before decoding JSON so a parse error cannot
    /// be mistaken for an HTTP failure. Keep provider-specific error labels.
    pub async fn json<T: DeserializeOwned>(self, operation: &'static str) -> TalosResult<T> {
        let request_context = self.request_context();
        let Self {
            response,
            diagnostics,
            request_id,
        } = self;
        let status = response.status().as_u16();
        let bytes = response.bytes().await.inspect_err(|error| {
            let Some(context) = &diagnostics else { return };
            tracing::warn!(
                event = "response_body_failure", phase = "body",
                provider = %context.provider, model = %context.model,
                protocol = context.protocol.as_str(), stream = context.stream,
                attempt = context.attempt, max_attempts = context.max_attempts, will_retry = false,
                http_status = status, upstream_request_id = request_id.as_deref(),
                elapsed_ms = context.started.elapsed().as_millis() as u64,
                response_headers_ms = context.headers_received.duration_since(context.started).as_millis() as u64,
                failure = transport_failure(error), is_connect = error.is_connect(),
                connect_secs = context.timeouts.connect_secs,
                response_secs = (!context.stream).then_some(context.timeouts.response_secs),
                "Model HTTP response body failed"
            );
        }).map_err(|error| transport_error(operation, error))?;
        serde_json::from_slice(&bytes).map_err(|error| {
            // Protocol decoders own valid typed responses, including terminal statuses.
            if let Some(upstream) = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|value| crate::error::stream_event_error(&value, &request_context))
            {
                return upstream;
            }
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
        request_id,
    }: ModelHttpResponse,
) -> impl Stream<Item = Result<Bytes, reqwest::Error>> {
    let status = response.status().as_u16();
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

#[cfg(test)]
#[path = "http_tls_tests.rs"]
mod tls_tests;
