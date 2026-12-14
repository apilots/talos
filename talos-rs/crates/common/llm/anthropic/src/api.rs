//! Talos LLM Anthropic provider.

use async_trait::async_trait;
use reqwest::{header, Client};
use talos_error::TalosResult;
use talos_llm_provider::http::{
    build_json_headers, endpoint_url, AuthHeaderMode, ClientHeaders, ModelHttpContext,
    ModelHttpResponse, ProviderHttpClients,
};
use talos_llm_provider::{
    protocols::{decode_messages, messages as messages_protocol, wire_effort},
    standard_reasoning_budget_tokens, validate_inline_attachments, Attachment, AttachmentKind,
    AttachmentUsage, ChatRequest, ChatResponse, ChatStream, LlmProtocol, LlmProvider,
    ModelBlockStream, PromptCacheSupport, ProviderHttpTimeouts, ReasoningEffort,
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
}

talos_llm_provider::impl_http_config_builders!(AnthropicConfig, base_url, default_model_option);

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

talos_llm_provider::impl_provider_http!(AnthropicProvider, AnthropicConfig, "anthropic", || {
    Client::builder().referer(false)
});

impl AnthropicProvider {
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

    pub(crate) fn build_headers(&self) -> TalosResult<header::HeaderMap> {
        let kind = self.endpoint_kind();
        let auth_mode = match kind {
            AnthropicEndpointKind::Official => AuthHeaderMode::XApiKey,
            AnthropicEndpointKind::Compatible => AuthHeaderMode::Bearer,
        };
        let mut headers = build_json_headers(
            auth_mode,
            Some(&self.config.api_key),
            "Anthropic",
            env!("CARGO_PKG_VERSION"),
            ClientHeaders::Talos,
        )?;
        if kind == AnthropicEndpointKind::Official {
            messages_protocol::insert_version_header(&mut headers);
        }
        Ok(headers)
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
                    effort: wire_effort(effort).to_owned(),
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
        standard_reasoning_budget_tokens(
            effort,
            "Maximum reasoning effort requires an adaptive-thinking model.",
        )
    }

    async fn send_chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let response = self.send_request(request, /*stream*/ false).await?;
        decode_messages(response, "Anthropic response decoding").await
    }

    async fn send_request(
        &self,
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<ModelHttpResponse> {
        self.validate_request_attachments(&request)?;
        let request_parameters = request.request_parameters.clone();
        let anthropic_req = Self::build_request(request, stream.then_some(true))?;
        let context = ModelHttpContext {
            provider: self.name(),
            model: &anthropic_req.model,
            protocol: LlmProtocol::Messages,
            stream,
        };
        self.clients
            .send_json_with_quota_check(
                endpoint_url(&self.config.base_url, "messages"),
                self.build_headers()?,
                &anthropic_req,
                &request_parameters,
                context,
                "Anthropic",
                Some(|body| {
                    body["error"]["details"]["error_code"] == "enforced_spend_limit_reached"
                }),
            )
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
