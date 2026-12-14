use async_trait::async_trait;
use serde_json::Value;
use talos_error::TalosResult;
use talos_types::talos::TalosContentItem;

use crate::runtimes::web_search::{run_with_config, WebSearchRequest};
use crate::spec::ToolBehaviorFlags;
use crate::{json_schema_for, Tool, ToolContext, ToolOutputPayload};

pub struct WebSearchTool;

#[async_trait]
impl Tool for WebSearchTool {
    tool_names!("WebSearch", alias = "web_search");

    fn description(&self) -> &str {
        "Search the public web for fresh information and return structured result hits."
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::read_only_parallel()
    }

    output_budget!(48 * 1024, preview_lines = 50, persist = false);

    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_for::<WebSearchRequest>())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request: WebSearchRequest = crate::decode_tool_input(input, "web_search")?;
        let default_config;
        let default_runtime_env;
        let (config, runtime_env) = if let Some(kernel_config) = context.kernel_config() {
            (&kernel_config.tools.web_search, &kernel_config.runtime_env)
        } else {
            default_config = talos_config::WebSearchToolConfig::default();
            default_runtime_env = talos_config::RuntimeEnv::default();
            (&default_config, &default_runtime_env)
        };
        let response = run_with_config(&request, config, runtime_env).await?;
        let mut content_items = response
            .hits
            .iter()
            .map(|hit| TalosContentItem::WebReference {
                url: hit.url.clone(),
                title: Some(hit.title.clone()),
                citation_id: Some(format!("web-{}", hit.rank)),
                snippet: Some(hit.snippet.clone()).filter(|value| !value.trim().is_empty()),
                source_domain: hit.source_domain.clone(),
                published_at: None,
                provider_rank: Some(hit.rank),
            })
            .collect::<Vec<_>>();
        if content_items.is_empty() {
            content_items.push(TalosContentItem::Text {
                text: "No search results matched the requested filters.".to_string(),
            });
        }
        ToolOutputPayload::success_json_with_content_items(
            &response,
            "serialize web_search response",
            content_items,
        )
    }
}

#[cfg(test)]
#[path = "web_search_tests.rs"]
mod tests;
