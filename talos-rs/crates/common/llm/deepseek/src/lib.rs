//! Talos LLM DeepSeek provider.

use async_trait::async_trait;
use reqwest::{header, Client};
use serde_json::Value;
use talos_error::TalosResult;
use talos_llm_provider::http::{
    build_json_headers, endpoint_url, AuthHeaderMode, ClientHeaders, ModelHttpContext,
    ModelHttpResponse, ProviderHttpClients,
};
use talos_llm_provider::{
    protocols::{
        chat as chat_protocol, decode_response, messages as messages_protocol, stream_protocol,
    },
    serialize_with_parameters, validate_inline_attachments, Attachment, AttachmentKind,
    AttachmentUsage, ChatMessage, ChatRequest, ChatResponse, ChatStream, LlmProtocol, LlmProvider,
    MessageInputKind, MessageInputOrigin, MessageInputSource, ModelBlockStream,
    ProviderHttpTimeouts, ReasoningEffort, Role,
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
    pub tls_insecure_skip_verify: bool,
    pub default_model: String,
    pub protocol: DeepSeekProtocol,
}

impl DeepSeekConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: "https://api.deepseek.com".to_string(),
            http_timeouts: None,
            tls_insecure_skip_verify: false,
            default_model: "deepseek-chat".to_string(),
            protocol: DeepSeekProtocol::Chat,
        }
    }
}

talos_llm_provider::impl_http_config_builders!(
    DeepSeekConfig,
    base_url,
    default_model,
    protocol(DeepSeekProtocol)
);

/// DeepSeek LLM provider.
pub struct DeepSeekProvider {
    config: DeepSeekConfig,
    clients: ProviderHttpClients,
}

talos_llm_provider::impl_provider_http!(
    DeepSeekProvider,
    DeepSeekConfig,
    "deepseek",
    Client::builder
);

impl DeepSeekProvider {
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

    fn llm_protocol(&self) -> LlmProtocol {
        match self.config.protocol {
            DeepSeekProtocol::Chat => LlmProtocol::Chat,
            DeepSeekProtocol::Messages => LlmProtocol::Messages,
        }
    }

    fn build_headers(&self) -> TalosResult<header::HeaderMap> {
        let auth_mode = match self.config.protocol {
            DeepSeekProtocol::Chat => AuthHeaderMode::Bearer,
            DeepSeekProtocol::Messages => AuthHeaderMode::XApiKey,
        };
        let mut headers = build_json_headers(
            auth_mode,
            Some(&self.config.api_key),
            "DeepSeek",
            env!("CARGO_PKG_VERSION"),
            ClientHeaders::Standard,
        )?;
        if self.config.protocol == DeepSeekProtocol::Messages {
            messages_protocol::insert_version_header(&mut headers);
        }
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
                serialize_with_parameters(
                    Self::build_chat_request(request, stream)?,
                    &request_parameters,
                )?,
            ),
            DeepSeekProtocol::Messages => (
                "anthropic/v1/messages",
                serialize_with_parameters(
                    Self::build_messages_request(request, stream.then_some(true))?,
                    &request_parameters,
                )?,
            ),
        };
        Ok((endpoint, body))
    }

    async fn send_chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let response = self.send_request(request, false).await?;
        let operation = match self.config.protocol {
            DeepSeekProtocol::Chat => "DeepSeek Chat response parsing",
            DeepSeekProtocol::Messages => "DeepSeek Messages response parsing",
        };
        decode_response(self.llm_protocol(), response, operation, "DeepSeek").await
    }

    async fn send_request(
        &self,
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<ModelHttpResponse> {
        let model = request.model.clone();
        let (endpoint, body) = self.request_body(request, stream)?;
        let context = ModelHttpContext {
            provider: self.name(),
            model: &model,
            protocol: self.llm_protocol(),
            stream,
        };
        self.clients
            .post_json(
                endpoint_url(&self.config.base_url, endpoint),
                self.build_headers()?,
                &body,
                context,
            )
            .send_accepted("DeepSeek")
            .await
            .map_err(|error| error.context(format!("DeepSeek {endpoint} request failed")))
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

    async fn stream(&self, request: ChatRequest) -> TalosResult<ChatStream> {
        let response = self.send_request(request, true).await?;
        Ok(stream_protocol(self.llm_protocol(), response, "DeepSeek"))
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let response = self.send_request(request, true).await?;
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
