//! Talos LLM OpenRouter provider.

use async_trait::async_trait;
use reqwest::{header, Client};
use serde_json::Value;
use talos_error::{TalosError, TalosResult};
use talos_llm_provider::http::{
    ModelHttpContext, ModelHttpResponse, ProviderHttpClients, TlsVerification,
};
use talos_llm_provider::{
    protocols::{
        chat as chat_protocol, messages as messages_protocol, responses as responses_protocol,
    },
    validate_inline_attachments, Attachment, AttachmentKind, AttachmentUsage, ChatRequest,
    ChatResponse, ChatStream, LlmProtocol, LlmProvider, ModelBlockStream, ProviderHttpTimeouts,
    ReasoningEffort,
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

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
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

    pub fn with_default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = model.into();
        self
    }

    pub fn with_protocol(mut self, protocol: OpenRouterProtocol) -> Self {
        self.protocol = protocol;
        self
    }
}

/// OpenRouter LLM provider.
pub struct OpenRouterProvider {
    config: OpenRouterConfig,
    clients: ProviderHttpClients,
}

impl OpenRouterProvider {
    pub fn with_http_retry(mut self, retry: talos_llm_provider::http::ProviderHttpRetry) -> Self {
        self.clients = self.clients.with_http_retry(retry);
        self
    }

    pub fn with_upstream_request_id_logging(mut self, enabled: bool) -> Self {
        self.clients = self.clients.with_upstream_request_id_logging(enabled);
        self
    }

    pub fn new(config: OpenRouterConfig) -> Self {
        let clients = ProviderHttpClients::new(
            Client::builder,
            config.http_timeouts.as_ref(),
            TlsVerification::for_provider("openrouter", config.tls_insecure_skip_verify),
        )
        .expect("Failed to build model HTTP clients");
        Self { config, clients }
    }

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

    fn reasoning_effort(reasoning_effort: Option<ReasoningEffort>) -> Option<String> {
        reasoning_effort.map(|effort| {
            match effort {
                ReasoningEffort::Light => "low",
                ReasoningEffort::Medium => "medium",
                ReasoningEffort::High => "high",
                ReasoningEffort::XHigh => "xhigh",
                ReasoningEffort::Max => "max",
            }
            .to_string()
        })
    }

    fn endpoint_url(&self, endpoint: &str) -> String {
        format!(
            "{}/{}",
            self.config.base_url.trim_end_matches('/'),
            endpoint.trim_start_matches('/')
        )
    }

    fn build_headers(&self) -> TalosResult<header::HeaderMap> {
        let authorization =
            header::HeaderValue::from_str(&format!("Bearer {}", self.config.api_key)).map_err(
                |error| {
                    TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        format!("OpenRouter API key cannot be encoded as an HTTP header: {error}"),
                    )
                },
            )?;
        let mut headers = header::HeaderMap::new();
        if !self.config.api_key.is_empty() {
            headers.insert(header::AUTHORIZATION, authorization);
        }
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
        headers.insert(
            header::USER_AGENT,
            header::HeaderValue::from_static(concat!("talos/", env!("CARGO_PKG_VERSION"))),
        );
        Ok(headers)
    }

    fn request_body(
        &self,
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<(&'static str, Value)> {
        self.validate_request_attachments(&request)?;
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
            TalosError::internal_with_source(
                "OpenRouter request serialization failed; technical details were withheld.",
                error,
            )
        })?;
        let body = talos_llm_provider::serialize_with_parameters(body, &request_parameters)?;
        Ok((endpoint, body))
    }

    async fn post(
        &self,
        endpoint: &str,
        model: &str,
        body: Value,
        stream: bool,
    ) -> TalosResult<ModelHttpResponse> {
        let protocol = match self.config.protocol {
            OpenRouterProtocol::Chat => LlmProtocol::Chat,
            OpenRouterProtocol::Responses => LlmProtocol::Responses,
            OpenRouterProtocol::Messages => LlmProtocol::Messages,
        };
        let context = ModelHttpContext {
            provider: self.name(),
            model,
            protocol,
            stream,
        };
        self.clients
            .post_json(
                self.endpoint_url(endpoint),
                self.build_headers()?,
                &body,
                context,
            )
            .send_accepted("OpenRouter")
            .await
            .map_err(|error| error.context(format!("OpenRouter {endpoint} request failed")))
    }

    async fn send_chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let protocol = self.config.protocol;
        let model = request.model.clone();
        let (endpoint, body) = self.request_body(request, false)?;
        let response = self.post(endpoint, &model, body, false).await?;
        match protocol {
            OpenRouterProtocol::Chat => {
                let response = response
                    .json::<chat_protocol::ChatCompletionResponse>(
                        "OpenRouter Chat response parsing",
                    )
                    .await?;
                chat_protocol::chat_response(response, "OpenRouter")
            }
            OpenRouterProtocol::Responses => {
                let context = response.request_context();
                let response = response
                    .json::<responses_protocol::ResponsesResponse>(
                        "OpenRouter Responses response parsing",
                    )
                    .await?;
                responses_protocol::chat_response(response).map_err(|error| error.context(context))
            }
            OpenRouterProtocol::Messages => {
                let response = response
                    .json::<messages_protocol::MessagesResponse>(
                        "OpenRouter Messages response parsing",
                    )
                    .await?;
                messages_protocol::chat_response(response)
            }
        }
    }

    async fn send_stream(&self, request: ChatRequest) -> TalosResult<ModelHttpResponse> {
        let model = request.model.clone();
        let (endpoint, body) = self.request_body(request, true)?;
        self.post(endpoint, &model, body, true).await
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
        validate_inline_attachments(attachments, |attachment| match attachment.kind {
            AttachmentKind::Image => matches!(
                attachment.media_type.as_str(),
                "image/png" | "image/jpeg" | "image/webp"
            ),
            AttachmentKind::File if self.config.protocol == OpenRouterProtocol::Messages => {
                attachment.media_type == "application/pdf"
            }
            AttachmentKind::File => matches!(
                attachment.media_type.as_str(),
                "application/msword"
                    | "application/pdf"
                    | "application/vnd.ms-excel"
                    | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
                    | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
                    | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                    | "text/csv"
            ),
        })
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        info!(protocol = ?self.config.protocol, "Sending chat request to OpenRouter API");
        self.send_chat(request).await
    }

    async fn chat_with_tools(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        self.send_chat(request).await
    }

    async fn stream(&self, request: ChatRequest) -> TalosResult<ChatStream> {
        let response = self.send_stream(request).await?;
        match self.config.protocol {
            OpenRouterProtocol::Chat => Ok(chat_protocol::stream(response, "OpenRouter")),
            OpenRouterProtocol::Responses => Ok(responses_protocol::stream(response, "OpenRouter")),
            OpenRouterProtocol::Messages => Ok(messages_protocol::stream(response, "OpenRouter")),
        }
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let response = self.send_stream(request).await?;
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
