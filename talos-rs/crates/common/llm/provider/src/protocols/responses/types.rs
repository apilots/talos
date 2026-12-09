use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Selects the official API's wire requirements or the existing compatible behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsesContract {
    Compatible,
    Official,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResponsesRequest {
    pub model: String,
    pub input: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ResponsesTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ResponsesToolChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ResponsesReasoning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResponsesTool {
    #[serde(rename = "type")]
    pub tool_type: String,
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum ResponsesToolChoice {
    Simple(String),
    Named { r#type: String, name: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct ResponsesReasoning {
    pub effort: String,
    /// Opts in to a displayable summary on endpoints that support it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<ResponsesReasoningSummary>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponsesReasoningSummary {
    Auto,
}

/// Provider-owned options applied by the shared Responses protocol encoder.
#[derive(Debug, Clone, Default)]
pub struct ResponsesRequestOptions {
    pub reasoning: Option<ResponsesReasoning>,
    pub include: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResponsesResponse {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub output_text: Option<String>,
    #[serde(default)]
    pub output: Vec<Value>,
    #[serde(default)]
    pub usage: Option<ResponsesUsage>,
    pub(super) error: Option<Value>,
}

/// Adds terminal metadata validated by the official API decoder.
#[derive(Debug, Clone, Deserialize)]
pub struct OfficialResponsesResponse {
    #[serde(flatten)]
    pub(super) response: ResponsesResponse,
    pub(super) error: Option<ResponsesError>,
    pub(super) incomplete_details: Option<ResponsesIncompleteDetails>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ResponsesError {
    pub code: Option<String>,
    #[serde(rename = "type")]
    pub error_type: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ResponsesIncompleteDetails {
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResponsesUsage {
    #[serde(default)]
    pub input_tokens: u32,
    #[serde(default)]
    pub output_tokens: u32,
    #[serde(default)]
    pub total_tokens: u32,
    #[serde(default)]
    pub input_tokens_details: Option<ResponsesInputTokensDetails>,
    #[serde(default)]
    pub output_tokens_details: Option<ResponsesOutputTokensDetails>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResponsesOutputTokensDetails {
    pub reasoning_tokens: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResponsesInputTokensDetails {
    #[serde(default)]
    pub cached_tokens: Option<u32>,
    #[serde(default)]
    pub cache_write_tokens: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ResponsesModelBlocks {
    pub provider_name: String,
    pub item_prefix: String,
}

impl ResponsesModelBlocks {
    pub fn openai() -> Self {
        Self {
            provider_name: "OpenAI".to_string(),
            item_prefix: "openai".to_string(),
        }
    }

    pub fn openrouter() -> Self {
        Self {
            provider_name: "OpenRouter".to_string(),
            item_prefix: "openrouter".to_string(),
        }
    }
}
