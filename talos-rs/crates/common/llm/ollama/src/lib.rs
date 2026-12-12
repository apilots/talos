//! Talos LLM Ollama provider.

use async_trait::async_trait;
use reqwest::{header, Client};
use talos_error::{TalosError, TalosResult};
use talos_llm_provider::http::{
    ModelHttpContext, ModelHttpResponse, ProviderHttpClients, TlsVerification,
};
use talos_llm_provider::{
    protocols::chat as chat_protocol, ChatRequest, ChatResponse, ChatStream, LlmProtocol,
    LlmProvider, ModelBlockStream, ProviderHttpTimeouts, ReasoningEffort,
};

/// Ollama API configuration.
#[derive(Debug, Clone)]
pub struct OllamaConfig {
    pub api_key: Option<String>,
    pub base_url: String,
    pub http_timeouts: Option<ProviderHttpTimeouts>,
    pub tls_insecure_skip_verify: bool,
    pub default_model: String,
}

impl OllamaConfig {
    pub fn new(base_url: impl Into<String>, default_model: impl Into<String>) -> Self {
        Self {
            api_key: None,
            base_url: base_url.into(),
            http_timeouts: None,
            tls_insecure_skip_verify: false,
            default_model: default_model.into(),
        }
    }

    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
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

    pub fn with_timeout(mut self, timeout_secs: u64) -> Self {
        self.http_timeouts = Some(ProviderHttpTimeouts {
            response_secs: timeout_secs,
            stream_total_secs: timeout_secs,
            ..ProviderHttpTimeouts::default()
        });
        self
    }
}

/// Ollama LLM provider.
pub struct OllamaProvider {
    config: OllamaConfig,
    clients: ProviderHttpClients,
}

impl OllamaProvider {
    pub fn with_http_retry(mut self, retry: talos_llm_provider::http::ProviderHttpRetry) -> Self {
        self.clients = self.clients.with_http_retry(retry);
        self
    }

    pub fn with_upstream_request_id_logging(mut self, enabled: bool) -> Self {
        self.clients = self.clients.with_upstream_request_id_logging(enabled);
        self
    }

    pub fn new(config: OllamaConfig) -> Self {
        let clients = ProviderHttpClients::new(
            Client::builder,
            config.http_timeouts.as_ref(),
            TlsVerification::for_provider("ollama", config.tls_insecure_skip_verify),
        )
        .expect("Failed to build model HTTP clients");
        Self { config, clients }
    }

    fn endpoint_url(&self) -> String {
        let base_url = self.config.base_url.trim_end_matches('/');
        if base_url.ends_with("/v1") {
            format!("{base_url}/chat/completions")
        } else {
            format!("{base_url}/v1/chat/completions")
        }
    }

    fn build_headers(&self) -> TalosResult<header::HeaderMap> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
        if let Some(api_key) = self.config.api_key.as_deref().filter(|key| !key.is_empty()) {
            let authorization = header::HeaderValue::from_str(&format!("Bearer {api_key}"))
                .map_err(|error| {
                    TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        format!("Ollama API key cannot be encoded as an HTTP header: {error}"),
                    )
                })?;
            headers.insert(header::AUTHORIZATION, authorization);
        }
        Ok(headers)
    }

    fn build_request(
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<chat_protocol::ChatCompletionRequest> {
        let reasoning_effort = request
            .reasoning_effort
            .map(|effort| {
                Ok(match effort {
                    ReasoningEffort::Light => "low",
                    ReasoningEffort::Medium => "medium",
                    ReasoningEffort::High | ReasoningEffort::XHigh => "high",
                    ReasoningEffort::Max => {
                        return Err(TalosError::new(
                            talos_error::ErrorCode::InvalidRequest,
                            "Maximum reasoning effort is not supported by this Ollama connection.",
                        ));
                    }
                }
                .to_string())
            })
            .transpose()?;
        chat_protocol::request(
            request,
            stream,
            chat_protocol::ChatCompletionRequestOptions {
                reasoning_effort,
                reasoning_continuation: chat_protocol::ChatReasoningContinuationFormat::Reasoning,
                ..Default::default()
            },
        )
    }

    async fn send(&self, request: ChatRequest, stream: bool) -> TalosResult<ModelHttpResponse> {
        self.validate_request_attachments(&request)?;
        let request_parameters = request.request_parameters.clone();
        let body = Self::build_request(request, stream)?;
        let context = ModelHttpContext {
            provider: self.name(),
            model: &body.model,
            protocol: LlmProtocol::Chat,
            stream,
        };
        self.clients
            .post_json(
                self.endpoint_url(),
                self.build_headers()?,
                &talos_llm_provider::serialize_with_parameters(&body, &request_parameters)?,
                context,
            )
            .send_accepted("Ollama")
            .await
    }
}

#[async_trait]
impl LlmProvider for OllamaProvider {
    fn name(&self) -> &str {
        "ollama"
    }

    fn default_model(&self) -> String {
        self.config.default_model.clone()
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let response = self.send(request, false).await?;
        let response = response
            .json::<chat_protocol::ChatCompletionResponse>("Ollama Chat response parsing")
            .await?;
        chat_protocol::chat_response(response, "Ollama")
    }

    async fn chat_with_tools(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        self.chat(request).await
    }

    async fn stream(&self, request: ChatRequest) -> TalosResult<ChatStream> {
        let response = self.send(request, true).await?;
        Ok(chat_protocol::stream(response, "Ollama"))
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let response = self.send(request, true).await?;
        Ok(chat_protocol::model_blocks(
            response,
            chat_protocol::ChatCompletionModelBlocks::ollama(),
        ))
    }
}

#[cfg(test)]
#[path = "ollama_tests.rs"]
mod tests;
