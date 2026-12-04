//! Talos LLM DeepSeek provider.

use async_trait::async_trait;
use reqwest::{header, Client, Response};
use serde_json::Value;
use talos_error::{TalosError, TalosResult};
use talos_llm_provider::{
    protocols::{chat as chat_protocol, messages as messages_protocol},
    read_model_response_json, validate_inline_attachments, Attachment, AttachmentKind,
    AttachmentUsage, ChatMessage, ChatRequest, ChatResponse, ChatStream, LlmProtocol, LlmProvider,
    MessageInputKind, MessageInputOrigin, MessageInputSource, ModelBlockStream, ModelHttpContext,
    ProviderHttpClients, ProviderHttpTimeouts, ReasoningEffort, Role,
};
use tracing::info;

// TODO(PR #50): Revalidate this mitigation on future DeepSeek Flash revisions;
// remove it after native API acceptance and argument-fidelity regressions pass.
const TOOL_ARGUMENT_FIDELITY_GUIDANCE: &str = concat!(
    "Tool argument fidelity: Historical context may quote text in XML using entities ",
    "such as &amp;, &lt;, and &gt;. These encodings describe historical data, not ",
    "replacement values for a new tool call. Subject to existing tool policies, ",
    "preserve the latest request's tool-argument text exactly. Do not copy entity ",
    "spellings from historical previews in place of literal operators such as && ",
    "or >. Preserve intentionally literal entity text when it is part of the ",
    "requested value; do not automatically HTML-decode tool arguments."
);

/// DeepSeek wire protocol selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepSeekProtocol {
    Chat,
    Messages,
}

/// DeepSeek API configuration.
#[derive(Debug, Clone)]
pub struct DeepSeekConfig {
    pub api_key: String,
    pub base_url: String,
    pub http_timeouts: Option<ProviderHttpTimeouts>,
    pub default_model: String,
    pub protocol: DeepSeekProtocol,
}

impl DeepSeekConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: "https://api.deepseek.com".to_string(),
            http_timeouts: None,
            default_model: "deepseek-chat".to_string(),
            protocol: DeepSeekProtocol::Chat,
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

    pub fn with_protocol(mut self, protocol: DeepSeekProtocol) -> Self {
        self.protocol = protocol;
        self
    }
}

/// DeepSeek LLM provider.
pub struct DeepSeekProvider {
    config: DeepSeekConfig,
    clients: ProviderHttpClients,
}

impl DeepSeekProvider {
    pub fn new(config: DeepSeekConfig) -> Self {
        let clients = ProviderHttpClients::new(Client::builder, config.http_timeouts.as_ref())
            .expect("Failed to build model HTTP clients");
        Self { config, clients }
    }

    pub(crate) fn build_chat_request(
        mut request: ChatRequest,
        stream: bool,
    ) -> TalosResult<chat_protocol::ChatCompletionRequest> {
        let effort = Self::reasoning_effort(request.reasoning_effort);
        if effort.is_some() {
            request.temperature = None;
            request.top_p = None;
        }
        let thinking = effort
            .as_ref()
            .map(|_| chat_protocol::ChatCompletionThinkingConfig {
                r#type: "enabled".to_string(),
            });
        chat_protocol::request(
            request,
            stream,
            chat_protocol::ChatCompletionRequestOptions {
                reasoning_effort: effort,
                thinking,
                reasoning_continuation:
                    chat_protocol::ChatReasoningContinuationFormat::ReasoningContent,
                ..Default::default()
            },
        )
    }

    pub(crate) fn build_messages_request(
        request: ChatRequest,
        stream: Option<bool>,
    ) -> TalosResult<messages_protocol::MessagesRequest> {
        let effort = Self::reasoning_effort(request.reasoning_effort);
        let thinking = effort
            .as_ref()
            .map(|_| messages_protocol::MessagesThinkingConfig {
                r#type: "enabled".to_string(),
                budget_tokens: None,
            });
        let output_config = effort.map(|effort| messages_protocol::MessagesOutputConfig { effort });
        messages_protocol::request(
            request,
            stream,
            messages_protocol::MessagesRequestOptions {
                thinking,
                output_config,
            },
        )
    }

    fn reasoning_effort(reasoning_effort: Option<ReasoningEffort>) -> Option<String> {
        reasoning_effort.map(|effort| {
            match effort {
                ReasoningEffort::Light => "low",
                ReasoningEffort::Medium | ReasoningEffort::High => "high",
                ReasoningEffort::XHigh => "max",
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
        let mut headers = header::HeaderMap::new();
        let key = match self.config.protocol {
            DeepSeekProtocol::Chat => format!("Bearer {}", self.config.api_key),
            DeepSeekProtocol::Messages => self.config.api_key.clone(),
        };
        let key = header::HeaderValue::from_str(&key).map_err(|error| {
            TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("DeepSeek API key cannot be encoded as an HTTP header: {error}"),
            )
        })?;
        match self.config.protocol {
            DeepSeekProtocol::Chat => {
                if !self.config.api_key.is_empty() {
                    headers.insert(header::AUTHORIZATION, key);
                }
            }
            DeepSeekProtocol::Messages => {
                if !self.config.api_key.is_empty() {
                    headers.insert("x-api-key", key);
                }
                headers.insert(
                    "anthropic-version",
                    header::HeaderValue::from_static("2023-06-01"),
                );
            }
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

    fn prepare_request(&self, mut request: ChatRequest) -> ChatRequest {
        if self.config.protocol == DeepSeekProtocol::Chat && request.reasoning_effort.is_some() {
            request.temperature = None;
            request.top_p = None;
        }
        if matches!(
            request.model.as_str(),
            "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-flash-vision-exp"
        ) && request
            .tools
            .as_ref()
            .is_some_and(|tools| !tools.is_empty())
        {
            let index = request
                .messages
                .iter()
                .position(|message| message.role != Role::System)
                .unwrap_or(request.messages.len());
            // Binding may run before observation and again at the transport boundary.
            // Keep the existing provider instruction exactly once in the final input.
            if !request.messages[..index]
                .iter()
                .any(|message| message.content == TOOL_ARGUMENT_FIDELITY_GUIDANCE)
            {
                request.messages.insert(
                    index,
                    ChatMessage::system(TOOL_ARGUMENT_FIDELITY_GUIDANCE).with_input_origin(
                        MessageInputOrigin {
                            kind: MessageInputKind::System,
                            source: MessageInputSource::Runtime,
                        },
                    ),
                );
            }
        }
        request
    }

    fn request_body(
        &self,
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<(&'static str, Value)> {
        self.validate_request_attachments(&request)?;
        let request = self.prepare_request(request);
        // TODO(PR #50): Recheck empty reasoning_content on future Flash revisions.
        // Preserve upstream emptiness in both transports; never synthesize reasoning
        // or retry a successful response merely to obtain a thinking block.
        let request_parameters = request.request_parameters.clone();
        let (endpoint, body) = match self.config.protocol {
            DeepSeekProtocol::Chat => (
                "chat/completions",
                serde_json::to_value(Self::build_chat_request(request, stream)?),
            ),
            DeepSeekProtocol::Messages => (
                "anthropic/v1/messages",
                serde_json::to_value(Self::build_messages_request(
                    request,
                    stream.then_some(true),
                )?),
            ),
        };
        let body = body.map_err(|error| {
            TalosError::internal_with_source(
                "DeepSeek request serialization failed; technical details were withheld.",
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
    ) -> TalosResult<Response> {
        let protocol = match self.config.protocol {
            DeepSeekProtocol::Chat => LlmProtocol::Chat,
            DeepSeekProtocol::Messages => LlmProtocol::Messages,
        };
        let context = ModelHttpContext {
            provider: self.name(),
            model,
            protocol,
            stream,
        };
        let response = self
            .clients
            .post_json(
                self.endpoint_url(endpoint),
                self.build_headers()?,
                &body,
                context,
            )
            .send()
            .await
            .map_err(|error| {
                let diagnostic = format!("DeepSeek {endpoint} request failed");
                talos_llm_provider::transport_error("DeepSeek request", error).context(diagnostic)
            })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        Err(talos_llm_provider::http_rejection_error("DeepSeek", response).await)
    }

    async fn send_chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let protocol = self.config.protocol;
        let model = request.model.clone();
        let (endpoint, body) = self.request_body(request, false)?;
        let response = self.post(endpoint, &model, body, false).await?;
        match protocol {
            DeepSeekProtocol::Chat => {
                let response =
                    read_model_response_json::<chat_protocol::ChatCompletionResponse>(response)
                        .await
                        .map_err(|error| {
                            talos_llm_provider::transport_error(
                                "DeepSeek Chat response parsing",
                                error,
                            )
                        })?;
                chat_protocol::chat_response(response, "DeepSeek")
            }
            DeepSeekProtocol::Messages => {
                let response =
                    read_model_response_json::<messages_protocol::MessagesResponse>(response)
                        .await
                        .map_err(|error| {
                            talos_llm_provider::transport_error(
                                "DeepSeek Messages response parsing",
                                error,
                            )
                        })?;
                messages_protocol::chat_response(response)
            }
        }
    }

    async fn send_stream(&self, request: ChatRequest) -> TalosResult<Response> {
        let model = request.model.clone();
        let (endpoint, body) = self.request_body(request, true)?;
        self.post(endpoint, &model, body, true).await
    }
}

#[async_trait]
impl LlmProvider for DeepSeekProvider {
    fn bind_request(&self, request: ChatRequest) -> TalosResult<ChatRequest> {
        Ok(self.prepare_request(request))
    }

    fn name(&self) -> &str {
        "deepseek"
    }

    fn default_model(&self) -> String {
        self.config.default_model.clone()
    }

    fn validate_attachments(
        &self,
        _model: &str,
        attachments: &[Attachment],
    ) -> TalosResult<AttachmentUsage> {
        validate_inline_attachments(attachments, |attachment| {
            attachment.kind == AttachmentKind::Image
                && matches!(
                    attachment.media_type.as_str(),
                    "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                )
        })
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        info!(protocol = ?self.config.protocol, "Sending chat request to DeepSeek API");
        self.send_chat(request).await
    }

    async fn chat_with_tools(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        self.send_chat(request).await
    }

    async fn stream(&self, request: ChatRequest) -> TalosResult<ChatStream> {
        let response = self.send_stream(request).await?;
        match self.config.protocol {
            DeepSeekProtocol::Chat => Ok(chat_protocol::stream(response, "DeepSeek")),
            DeepSeekProtocol::Messages => Ok(messages_protocol::stream(response, "DeepSeek")),
        }
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let response = self.send_stream(request).await?;
        match self.config.protocol {
            DeepSeekProtocol::Chat => Ok(chat_protocol::model_blocks(
                response,
                chat_protocol::ChatCompletionModelBlocks {
                    provider_name: "DeepSeek".to_owned(),
                    item_prefix: "deepseek".to_owned(),
                    reasoning_keys: &["reasoning_content"],
                    segment_after_boundary: false,
                    ignore_empty_text: true,
                    ignore_whitespace_reasoning: false,
                    ignore_reasoning_after_assistant: false,
                    reasoning_format: chat_protocol::ChatReasoningStreamFormat::TextAliases,
                },
            )),
            DeepSeekProtocol::Messages => Ok(messages_protocol::model_blocks(
                response, "DeepSeek", "deepseek",
            )),
        }
    }
}

#[cfg(test)]
#[path = "deepseek_tests.rs"]
mod tests;
