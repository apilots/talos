use async_trait::async_trait;
use serde_json::Value;
use talos_error::{TalosError, TalosResult};
use talos_types::MemorySearchRequest;

use crate::spec::ToolBehaviorFlags;
use crate::{Tool, ToolContext, ToolOutputPayload};

pub struct MemorySearchTool;

#[async_trait]
impl Tool for MemorySearchTool {
    tool_names!("MemorySearch", alias = "memory_search");

    fn description(&self) -> &str {
        "Search long-term memory and return bounded summaries with stable memory IDs."
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags {
            read_only: true,
            concurrency_safe: true,
            ..Default::default()
        }
    }

    output_budget!(32 * 1024, preview_lines = 40, persist = false);

    fn parameters_schema(&self) -> Option<Value> {
        Some(serde_json::json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 20},
                "kinds": {
                    "type": "array",
                    "items": {"enum": ["preference", "fact", "decision", "task", "episode"]}
                },
                "sinceAt": {"type": "integer"},
                "untilAt": {"type": "integer"}
            }
        }))
    }

    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        let query = input
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if query.is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "query is required".to_string(),
            ));
        }
        Ok(())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let (reader, scope) = context.require_memory_reader_and_scope("memory_search")?;
        let request: MemorySearchRequest = crate::decode_tool_request(input, "memory_search")?;
        let response = reader.search(scope, request).await?;
        ToolOutputPayload::success_json(&response, "serialize memory_search result")
    }
}
