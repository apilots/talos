//! HTTP deadlines and stream diagnostics shared by model connections.
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::{Client, ClientBuilder};
use talos_error::{TalosError, TalosResult};
pub use talos_types::ProviderHttpTimeouts;

/// HTTP clients selected by response mode, independently of the model API dialect.
pub struct ProviderHttpClients {
    response: Client,
    stream: Client,
    pub(crate) timeouts: ProviderHttpTimeouts,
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

    pub fn for_request(&self, stream: bool) -> &Client {
        if stream {
            &self.stream
        } else {
            &self.response
        }
    }

    /// Attach diagnostics to a successful streaming response immediately after headers arrive.
    /// Use the model and wire protocol sent upstream and the instant just before sending.
    /// The shared response reader observes progress without changing deadlines or parsing.
    pub fn attach_stream_diagnostics(
        &self,
        response: &mut reqwest::Response,
        provider: &str,
        model: &str,
        protocol: &'static str,
        started: Instant,
    ) {
        response.extensions_mut().insert(StreamDiagnostics {
            provider: provider.to_owned(),
            model: model.to_owned(),
            protocol,
            started,
            headers_received: Instant::now(),
            timeouts: self.timeouts.clone(),
        });
    }
}

#[derive(Clone)]
struct StreamDiagnostics {
    provider: String,
    model: String,
    protocol: &'static str,
    started: Instant,
    headers_received: Instant,
    timeouts: ProviderHttpTimeouts,
}

/// Observe HTTP byte delivery before SSE decoding without changing stream behavior.
pub(crate) fn response_bytes_stream(
    response: reqwest::Response,
) -> impl Stream<Item = Result<Bytes, reqwest::Error>> {
    let diagnostics = response.extensions().get::<StreamDiagnostics>().cloned();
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
                let failure = if error.is_timeout() { "timeout" } else { "transport" };
                tracing::warn!(
                    event = "stream_failure", phase = "stream",
                    provider = %context.provider, model = %context.model,
                    protocol = context.protocol, stream = true,
                    attempt = 1, max_attempts = 1, will_retry = false,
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
