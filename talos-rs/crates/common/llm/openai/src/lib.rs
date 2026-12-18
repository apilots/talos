//! Talos LLM OpenAI provider.

use async_trait::async_trait;
use reqwest::{header, Client};
use talos_error::TalosResult;
use talos_llm_provider::http::{
    build_json_headers, endpoint_url, AuthHeaderMode, ClientHeaders, ModelHttpContext,
    ModelHttpResponse, ProviderHttpClients,
};
use talos_llm_provider::{
    protocols::{responses as responses_protocol, wire_effort},
    validate_standard_inline_attachments, Attachment, AttachmentUsage, ChatRequest, ChatResponse,
    ChatStream, LlmProtocol, LlmProvider, ModelBlockStream, ProviderHttpTimeouts,
};
use tracing::info;

/// OpenAI API configuration.
#[derive(Debug, Clone)]
pub struct OpenAIConfig {
    pub api_key: String,
    pub base_url: String,
    pub http_timeouts: Option<ProviderHttpTimeouts>,
    pub tls_insecure_skip_verify: bool,
    pub default_model: String,
}

impl OpenAIConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: "https://api.openai.com/v1".to_string(),
            http_timeouts: None,
            tls_insecure_skip_verify: false,
            default_model: "gpt-5.5".to_string(),
        }
    }
}

talos_llm_provider::impl_http_config_builders!(OpenAIConfig, base_url, default_model);

/// OpenAI LLM provider.
pub struct OpenAIProvider {
    config: OpenAIConfig,
    clients: ProviderHttpClients,
}

talos_llm_provider::impl_provider_http!(OpenAIProvider, OpenAIConfig, "openai", Client::builder);

impl OpenAIProvider {
    fn build_headers(&self) -> TalosResult<header::HeaderMap> {
        build_json_headers(
            AuthHeaderMode::Bearer,
            Some(&self.config.api_key),
            "OpenAI",
            env!("CARGO_PKG_VERSION"),
            ClientHeaders::Talos,
        )
    }

    fn responses_request(
        &self,
        request: ChatRequest,
        stream: Option<bool>,
    ) -> TalosResult<responses_protocol::ResponsesRequest> {
        let reasoning = Self::effective_reasoning_effort(&request).map(|effort| {
            let summary =
                (effort != "none").then_some(responses_protocol::ResponsesReasoningSummary::Auto);
            responses_protocol::ResponsesReasoning { effort, summary }
        });
        let mut encoded = responses_protocol::request_with_contract(
            request,
            stream,
            responses_protocol::ResponsesRequestOptions {
                reasoning,
                include: Some(vec!["reasoning.encrypted_content".to_string()]),
            },
            responses_protocol::ResponsesContract::Official,
        )?;
        // Talos manages history locally and accepts tool schemas with optional fields.
        encoded.store = Some(false);
        for tool in encoded.tools.iter_mut().flatten() {
            tool.strict = Some(false);
            tool.parameters.get_or_insert(serde_json::Value::Null);
        }
        Ok(encoded)
    }

    fn responses_url(&self) -> String {
        endpoint_url(&self.config.base_url, "responses")
    }

    fn effective_reasoning_effort(request: &ChatRequest) -> Option<String> {
        request
            .reasoning_effort
            .map(|effort| wire_effort(effort).to_owned())
            .or_else(|| {
                // GPT-6 Sol supports "none"; GPT-6.1 Sol is a distinct model that requires reasoning.
                matches!(
                    request.model.as_str(),
                    "gpt-6-luna" | "gpt-6-sol" | "gpt-6.1-terra"
                )
                .then(|| "none".to_owned())
            })
    }

    async fn send_responses(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        let response = self.send_model_request(request, /*stream*/ false).await?;
        let context = response.request_context();
        let response = response.json("OpenAI response decoding").await?;
        responses_protocol::official_chat_response(response).map_err(|error| error.context(context))
    }

    async fn send_model_request(
        &self,
        request: ChatRequest,
        stream: bool,
    ) -> TalosResult<ModelHttpResponse> {
        self.validate_request_attachments(&request)?;
        let request_parameters = request.request_parameters.clone();
        let body = self.responses_request(request, stream.then_some(true))?;
        let context = ModelHttpContext {
            provider: self.name(),
            model: &body.model,
            protocol: LlmProtocol::Responses,
            stream,
        };
        self.clients
            .send_json(
                self.responses_url(),
                self.build_headers()?,
                &body,
                &request_parameters,
                context,
                "OpenAI",
            )
            .await
    }
}

#[async_trait]
impl LlmProvider for OpenAIProvider {
    fn name(&self) -> &str {
        "openai"
    }

    fn default_model(&self) -> String {
        self.config.default_model.clone()
    }

    /// Accepts the media types supported by OpenAI's inline file protocols.
    fn validate_attachments(
        &self,
        _model: &str,
        attachments: &[Attachment],
    ) -> TalosResult<AttachmentUsage> {
        validate_standard_inline_attachments(attachments, false)
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        info!("Sending chat request to OpenAI API");
        self.send_responses(request).await
    }

    async fn stream(&self, request: ChatRequest) -> TalosResult<ChatStream> {
        let response = self.send_model_request(request, /*stream*/ true).await?;
        Ok(responses_protocol::stream_with_contract(
            response,
            "OpenAI",
            responses_protocol::ResponsesContract::Official,
        ))
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let response = self.send_model_request(request, /*stream*/ true).await?;
        Ok(responses_protocol::model_blocks_with_contract(
            response,
            responses_protocol::ResponsesModelBlocks::openai(),
            responses_protocol::ResponsesContract::Official,
        ))
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
