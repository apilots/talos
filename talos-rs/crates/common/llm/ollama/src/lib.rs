//! Talos LLM Ollama provider.

use async_trait::async_trait;
use reqwest::Client;
use talos_error::{TalosError, TalosResult};
use talos_llm_provider::http::{
    build_json_headers, AuthHeaderMode, ClientHeaders, ModelHttpContext, ModelHttpResponse,
    ProviderHttpClients,
};
use talos_llm_provider::{
    protocols::{chat as chat_protocol, decode_chat},
    ChatRequest, ChatResponse, ChatStream, LlmProtocol, LlmProvider, ModelBlockStream,
    ProviderHttpTimeouts, ReasoningEffort,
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
}

talos_llm_provider::impl_http_config_builders!(OllamaConfig, api_key_option);

/// Ollama LLM provider.
pub struct OllamaProvider {
    config: OllamaConfig,
    clients: ProviderHttpClients,
}

talos_llm_provider::impl_provider_http!(OllamaProvider, OllamaConfig, "ollama", Client::builder);

impl OllamaProvider {
    fn endpoint_url(&self) -> String {
        let base_url = self.config.base_url.trim_end_matches('/');
        if base_url.ends_with("/v1") {
            format!("{base_url}/chat/completions")
        } else {
            format!("{base_url}/v1/chat/completions")
        }
    }

    fn build_headers(&self) -> TalosResult<reqwest::header::HeaderMap> {
        build_json_headers(
            AuthHeaderMode::Bearer,
            self.config.api_key.as_deref(),
            "Ollama",
            env!("CARGO_PKG_VERSION"),
            ClientHeaders::Standard,
        )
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
            .send_json(
                self.endpoint_url(),
                self.build_headers()?,
                &body,
                &request_parameters,
                context,
                "Ollama",
            )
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
        decode_chat(response, "Ollama Chat response parsing", "Ollama").await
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
