//! Talos LLM Anthropic provider.

use async_trait::async_trait;
use reqwest::{header, Client};
use talos_error::{TalosError, TalosResult};
use talos_llm_provider::http::{
    ModelHttpContext, ModelHttpResponse, ProviderHttpClients, TlsVerification,
};
use talos_llm_provider::{
    protocols::messages as messages_protocol, validate_inline_attachments, Attachment,
    AttachmentKind, AttachmentUsage, ChatRequest, ChatResponse, ChatStream, LlmProtocol,
    LlmProvider, ModelBlockStream, PromptCacheSupport, ProviderHttpTimeouts, ReasoningEffort,
};
use tracing::info;

/// Anthropic API configuration.
#[derive(Debug, Clone)]
pub struct AnthropicConfig {
    pub api_key: String,
    pub base_url: String,
    pub http_timeouts: Option<ProviderHttpTimeouts>,
    pub tls_insecure_skip_verify: bool,
    pub default_model: Option<String>,
}

impl AnthropicConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: "https://api.anthropic.com/v1".to_string(),
            http_timeouts: None,
            tls_insecure_skip_verify: false,
            default_model: None,
        }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Use the shared HTTP policy when no explicit deadlines are supplied.
    pub fn with_http_timeouts(mut self, timeouts: Option<ProviderHttpTimeouts>) -> Self {
        self.http_timeouts = timeouts;
        self
    }

    pub fn with_tls_insecure_skip_verify(mut self, skip: bool) -> Self {
        self.tls_insecure_skip_verify = skip;
        self
    }

    pub fn with_timeout(mut self, secs: u64) -> Self {
        self.http_timeouts = Some(ProviderHttpTimeouts {
            response_secs: secs,
            stream_total_secs: secs,
            ..ProviderHttpTimeouts::default()
        });
        self
    }

    pub fn with_default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = Some(model.into());
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnthropicEndpointKind {
    Official,
    Compatible,
}

/// Anthropic LLM provider.
pub struct AnthropicProvider {
    config: AnthropicConfig,
    clients: ProviderHttpClients,
}

impl AnthropicProvider {
    pub fn with_http_retry(mut self, retry: talos_llm_provider::http::ProviderHttpRetry) -> Self {
        self.clients = self.clients.with_http_retry(retry);
        self
    }

    pub fn with_upstream_request_id_logging(mut self, enabled: bool) -> Self {
        self.clients = self.clients.with_upstream_request_id_logging(enabled);
        self
    }

    pub fn new(config: AnthropicConfig) -> Self {
        let clients = ProviderHttpClients::new(
            || Client::builder().referer(false),
            config.http_timeouts.as_ref(),
            TlsVerification::for_provider("anthropic", config.tls_insecure_skip_verify),
        )
        .expect("Failed to build model HTTP clients");
        Self { config, clients }
    }

    fn endpoint_kind_for_base_url(base_url: &str) -> AnthropicEndpointKind {
        let base_url = base_url.trim_end_matches('/');
        if base_url.contains("api.anthropic.com") {
            AnthropicEndpointKind::Official
        } else {
            AnthropicEndpointKind::Compatible
        }
    }

    fn endpoint_kind(&self) -> AnthropicEndpointKind {
        Self::endpoint_kind_for_base_url(&self.config.base_url)
    }

    fn insert_header_value(
        headers: &mut header::HeaderMap,
        name: &'static str,
        value: impl AsRef<str>,
    ) {
        if let Ok(header_value) = header::HeaderValue::from_str(value.as_ref()) {
            headers.insert(name, header_value);
        }
    }

    fn insert_talos_headers(headers: &mut header::HeaderMap) {
        headers.insert(header::ACCEPT, header::HeaderValue::from_static("*/*"));
        headers.insert("x-talos-client", header::HeaderValue::from_static("talos"));
        headers.insert(
            "x-talos-version",
            header::HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
        );
        Self::insert_header_value(
            headers,
            header::USER_AGENT.as_str(),
            format!("talos/{}", env!("CARGO_PKG_VERSION")),
        );
    }

    pub(crate) fn build_headers(&self) -> header::HeaderMap {
        let mut headers = header::HeaderMap::new();

        match self.endpoint_kind() {
            AnthropicEndpointKind::Official => {
                if !self.config.api_key.is_empty() {
                    headers.insert(
                        "x-api-key",
                        header::HeaderValue::from_str(&self.config.api_key).unwrap(),
                    );
                }
                headers.insert(
                    "anthropic-version",
                    header::HeaderValue::from_static("2023-06-01"),
                );
            }
            AnthropicEndpointKind::Compatible => {
                if !self.config.api_key.is_empty() {
                    headers.insert(
                        header::AUTHORIZATION,
                        header::HeaderValue::from_str(&format!("Bearer {}", self.config.api_key))
                            .unwrap(),
                    );
                }
            }
        }

        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
        Self::insert_talos_headers(&mut headers);
        headers
    }

    pub(crate) fn build_request(
        request: ChatRequest,
        stream: Option<bool>,
    ) -> TalosResult<messages_protocol::MessagesRequest> {
        let adaptive = request
            .request_parameters
            .get("thinking")
            .and_then(|value| value.get("type"))
            .and_then(serde_json::Value::as_str)
            == Some("adaptive");
        let thinking = if adaptive {
            None
        } else {
            request
                .reasoning_effort
                .map(|effort| {
                    Self::reasoning_budget_tokens(effort).map(|budget| {
                        messages_protocol::MessagesThinkingConfig {
                            r#type: "enabled".to_string(),
                            budget_tokens: Some(budget),
                        }
                    })
                })
                .transpose()?
        };
        let output_config = if adaptive {
            request
                .reasoning_effort
                .map(|effort| messages_protocol::MessagesOutputConfig {
                    effort: talos_llm_provider::protocols::chat::reasoning_effort(effort),
                })
        } else {
            None
        };
        messages_protocol::request(
            request,
            stream,
            messages_protocol::MessagesRequestOptions {
                thinking,
                output_config,
            },
        )
    }

    fn reasoning_budget_tokens(effort: ReasoningEffort) -> TalosResult<u32> {
        Ok(match effort {
            ReasoningEffort::Light => 1024,
            ReasoningEffort::Medium => 2048,
            ReasoningEffort::High => 4096,
            ReasoningEffort::XHigh => 8192,
            ReasoningEffort::Max => {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Maximum reasoning effort requires an adaptive-thinking model.",
                ));
            }
        })
    }

    async fn send_chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let response = self.send_request(request, /*stream*/ false).await?;
        let anthropic_resp = response.json("Anthropic response decoding").await?;
        messages_protocol::chat_response(anthropic_resp)
    }

    async fn send_request(
        &self,
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<ModelHttpResponse> {
        self.validate_request_attachments(&request)?;
        let request_parameters = request.request_parameters.clone();
        let anthropic_req = Self::build_request(request, stream.then_some(true))?;
        let body =
            talos_llm_provider::serialize_with_parameters(&anthropic_req, &request_parameters)?;
        let context = ModelHttpContext {
            provider: self.name(),
            model: &anthropic_req.model,
            protocol: LlmProtocol::Messages,
            stream,
        };
        self.clients
            .post_json(
                format!("{}/messages", self.config.base_url),
                self.build_headers(),
                &body,
                context,
            )
            .with_quota_check(|body| {
                body["error"]["details"]["error_code"] == "enforced_spend_limit_reached"
            })
            .send_accepted("Anthropic")
            .await
    }
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    fn default_model(&self) -> String {
        self.config
            .default_model
            .as_deref()
            .unwrap_or("claude-sonnet-4-6")
            .to_string()
    }

    /// Accepts image inputs and PDF document blocks supported by Messages.
    fn validate_attachments(
        &self,
        _model: &str,
        attachments: &[Attachment],
    ) -> TalosResult<AttachmentUsage> {
        validate_inline_attachments(attachments, |attachment| match attachment.kind {
            AttachmentKind::Image => matches!(
                attachment.media_type.as_str(),
                "image/png" | "image/jpeg" | "image/webp"
            ),
            AttachmentKind::File => attachment.media_type == "application/pdf",
        })
    }

    fn prompt_cache_support(&self) -> PromptCacheSupport {
        PromptCacheSupport::RequestLevel
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        info!("Sending chat request to Anthropic API");
        self.send_chat(request).await
    }

    async fn chat_with_tools(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        info!("Sending tool-aware chat request to Anthropic API");
        self.send_chat(request).await
    }

    async fn stream(&self, request: ChatRequest) -> TalosResult<ChatStream> {
        let response = self.send_request(request, /*stream*/ true).await?;
        Ok(messages_protocol::stream(response, "Anthropic"))
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let response = self.send_request(request, /*stream*/ true).await?;
        Ok(messages_protocol::model_blocks(
            response,
            "Anthropic",
            "anthropic",
        ))
    }
}
