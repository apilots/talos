//! Talos LLM OpenRouter provider.

use async_trait::async_trait;
use reqwest::Client;
use talos_error::TalosResult;
use talos_llm_provider::http::{
    build_json_headers, endpoint_url, AuthHeaderMode, ClientHeaders, ModelHttpContext,
    ModelHttpResponse, ProviderHttpClients,
};
use talos_llm_provider::{
    protocols::{
        chat as chat_protocol, decode_response, messages as messages_protocol,
        responses as responses_protocol, stream_protocol, wire_effort,
    },
    validate_standard_inline_attachments, Attachment, AttachmentUsage, ChatRequest, ChatResponse,
    ChatStream, LlmProtocol, LlmProvider, ModelBlockStream, ProviderHttpTimeouts, ReasoningEffort,
};
use tracing::info;

/// OpenRouter wire protocol selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenRouterProtocol {
    Chat,
    Responses,
    Messages,
}

/// OpenRouter API configuration.
#[derive(Debug, Clone)]
pub struct OpenRouterConfig {
    pub api_key: String,
    pub base_url: String,
    pub http_timeouts: Option<ProviderHttpTimeouts>,
    pub tls_insecure_skip_verify: bool,
    pub default_model: String,
    pub protocol: OpenRouterProtocol,
}

impl OpenRouterConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: "https://openrouter.ai/api/v1".to_string(),
            http_timeouts: None,
            tls_insecure_skip_verify: false,
            default_model: "openrouter/auto".to_string(),
            protocol: OpenRouterProtocol::Chat,
        }
    }
}

talos_llm_provider::impl_http_config_builders!(
    OpenRouterConfig,
    base_url,
    default_model,
    protocol(OpenRouterProtocol)
);

/// OpenRouter LLM provider.
pub struct OpenRouterProvider {
    config: OpenRouterConfig,
    clients: ProviderHttpClients,
}

talos_llm_provider::impl_provider_http!(
    OpenRouterProvider,
    OpenRouterConfig,
    "openrouter",
    Client::builder
);

impl OpenRouterProvider {
    pub(crate) fn build_chat_request(
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<chat_protocol::ChatCompletionRequest> {
        let reasoning = Self::reasoning_effort(request.reasoning_effort)
            .map(|effort| chat_protocol::ChatCompletionReasoningConfig { effort });
        chat_protocol::request(
            request,
            stream,
            chat_protocol::ChatCompletionRequestOptions {
                reasoning,
                reasoning_continuation:
                    chat_protocol::ChatReasoningContinuationFormat::ReasoningDetails,
                ..Default::default()
            },
        )
    }

    pub(crate) fn build_responses_request(
        request: ChatRequest,
        stream: Option<bool>,
    ) -> TalosResult<responses_protocol::ResponsesRequest> {
        let reasoning = Self::reasoning_effort(request.reasoning_effort).map(|effort| {
            responses_protocol::ResponsesReasoning {
                effort,
                summary: None,
            }
        });
        let include = reasoning
            .as_ref()
            .map(|_| vec!["reasoning.encrypted_content".to_string()]);
        responses_protocol::request(
            request,
            stream,
            responses_protocol::ResponsesRequestOptions { reasoning, include },
        )
    }

    pub(crate) fn build_messages_request(
        request: ChatRequest,
        stream: Option<bool>,
    ) -> TalosResult<messages_protocol::MessagesRequest> {
        let output_config = Self::reasoning_effort(request.reasoning_effort)
            .map(|effort| messages_protocol::MessagesOutputConfig { effort });
        messages_protocol::request(
            request,
            stream,
            messages_protocol::MessagesRequestOptions {
                output_config,
                ..Default::default()
            },
        )
    }

    fn llm_protocol(&self) -> LlmProtocol {
        match self.config.protocol {
            OpenRouterProtocol::Chat => LlmProtocol::Chat,
            OpenRouterProtocol::Responses => LlmProtocol::Responses,
            OpenRouterProtocol::Messages => LlmProtocol::Messages,
        }
    }

    fn reasoning_effort(reasoning_effort: Option<ReasoningEffort>) -> Option<String> {
        reasoning_effort.map(|effort| wire_effort(effort).to_owned())
    }

    fn build_headers(&self) -> TalosResult<reqwest::header::HeaderMap> {
        build_json_headers(
            AuthHeaderMode::Bearer,
            Some(self.config.api_key.as_str()),
            "OpenRouter",
            env!("CARGO_PKG_VERSION"),
            ClientHeaders::Standard,
        )
    }

    async fn send_chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let response = self.send_request(request, false).await?;
        let operation = match self.config.protocol {
            OpenRouterProtocol::Chat => "OpenRouter Chat response parsing",
            OpenRouterProtocol::Responses => "OpenRouter Responses response parsing",
            OpenRouterProtocol::Messages => "OpenRouter Messages response parsing",
        };
        decode_response(self.llm_protocol(), response, operation, "OpenRouter").await
    }

    async fn send_request(
        &self,
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<ModelHttpResponse> {
        self.validate_request_attachments(&request)?;
        let model = request.model.clone();
        let request_parameters = request.request_parameters.clone();
        let (endpoint, body) = match self.config.protocol {
            OpenRouterProtocol::Chat => (
                "chat/completions",
                serde_json::to_value(Self::build_chat_request(request, stream)?),
            ),
            OpenRouterProtocol::Responses => (
                "responses",
                serde_json::to_value(Self::build_responses_request(
                    request,
                    stream.then_some(true),
                )?),
            ),
            OpenRouterProtocol::Messages => (
                "messages",
                serde_json::to_value(Self::build_messages_request(
                    request,
                    stream.then_some(true),
                )?),
            ),
        };
        let body = body.map_err(|error| {
            talos_error::TalosError::internal_with_source(
                "OpenRouter request serialization failed; technical details were withheld.",
                error,
            )
        })?;
        let context = ModelHttpContext {
            provider: self.name(),
            model: &model,
            protocol: self.llm_protocol(),
            stream,
        };
        self.clients
            .send_json(
                endpoint_url(&self.config.base_url, endpoint),
                self.build_headers()?,
                &body,
                &request_parameters,
                context,
                "OpenRouter",
            )
            .await
            .map_err(|error| error.context(format!("OpenRouter {endpoint} request failed")))
    }
}

#[async_trait]
impl LlmProvider for OpenRouterProvider {
    fn name(&self) -> &str {
        "openrouter"
    }

    fn default_model(&self) -> String {
        self.config.default_model.clone()
    }

    /// Applies the selected OpenRouter protocol's inline media policy.
    fn validate_attachments(
        &self,
        _model: &str,
        attachments: &[Attachment],
    ) -> TalosResult<AttachmentUsage> {
        validate_standard_inline_attachments(
            attachments,
            self.config.protocol == OpenRouterProtocol::Messages,
        )
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        info!(protocol = ?self.config.protocol, "Sending chat request to OpenRouter API");
        self.send_chat(request).await
    }

    async fn stream(&self, request: ChatRequest) -> TalosResult<ChatStream> {
        let response = self.send_request(request, true).await?;
        Ok(stream_protocol(self.llm_protocol(), response, "OpenRouter"))
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let response = self.send_request(request, true).await?;
        match self.config.protocol {
            OpenRouterProtocol::Chat => Ok(chat_protocol::model_blocks(
                response,
                chat_protocol::ChatCompletionModelBlocks::openrouter(),
            )),
            OpenRouterProtocol::Responses => Ok(responses_protocol::model_blocks(
                response,
                responses_protocol::ResponsesModelBlocks::openrouter(),
            )),
            OpenRouterProtocol::Messages => Ok(messages_protocol::model_blocks(
                response,
                "OpenRouter",
                "openrouter",
            )),
        }
    }
}

#[cfg(test)]
#[path = "openrouter_tests.rs"]
mod tests;
