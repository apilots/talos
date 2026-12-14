use async_trait::async_trait;
use serde_json::Value;
use talos_error::TalosResult;
use talos_types::talos::TalosContentItem;

use crate::runtimes::web_fetch::{run, WebFetchRequest};
use crate::spec::ToolBehaviorFlags;
use crate::{json_schema_for, Tool, ToolContext, ToolOutputPayload};

pub struct WebFetchTool;

#[async_trait]
impl Tool for WebFetchTool {
    tool_names!("WebFetch", alias = "web_fetch");

    fn description(&self) -> &str {
        "Fetch a public web page, extract readable content, and return a structured summary."
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::read_only_parallel()
    }

    output_budget!(64 * 1024, preview_lines = 80, persist = true);

    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_for::<WebFetchRequest>())
    }

    async fn execute_payload(
        &self,
        input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request: WebFetchRequest = crate::decode_tool_input(input, "web_fetch")?;
        let response = run(&request).await?;
        ToolOutputPayload::success_json_with_content_items(
            &response,
            "serialize web_fetch response",
            vec![
                TalosContentItem::WebReference {
                    url: response.final_url.clone(),
                    title: response.title.clone(),
                    citation_id: Some("web-fetch-1".to_string()),
                    snippet: None,
                    source_domain: None,
                    published_at: None,
                    provider_rank: None,
                },
                TalosContentItem::Text {
                    text: response.content.clone(),
                },
            ],
        )
    }
}
