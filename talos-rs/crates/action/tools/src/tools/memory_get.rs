use async_trait::async_trait;
use serde_json::Value;
use talos_error::{TalosError, TalosResult};
use talos_types::MemoryGetRequest;

use crate::spec::ToolBehaviorFlags;
use crate::{Tool, ToolContext, ToolOutputPayload};

pub struct MemoryGetTool;

#[async_trait]
impl Tool for MemoryGetTool {
    tool_names!("MemoryGet", alias = "memory_get");

    fn description(&self) -> &str {
        "Get one complete long-term memory by the ID returned from MemorySearch."
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags {
            read_only: true,
            concurrency_safe: true,
            ..Default::default()
        }
    }

    output_budget!(32 * 1024, preview_lines = 60, persist = false);

    fn parameters_schema(&self) -> Option<Value> {
        Some(serde_json::json!({
            "type": "object",
            "required": ["memoryId"],
            "properties": {
                "memoryId": {"type": "string"}
            }
        }))
    }

    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        let memory_id = input
            .get("memoryId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if memory_id.is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "memoryId is required".to_string(),
            ));
        }
        Ok(())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let (reader, scope) = context.require_memory_reader_and_scope("memory_get")?;
        let request: MemoryGetRequest = crate::decode_tool_request(input, "memory_get")?;
        let response = reader.get(scope, request).await?;
        ToolOutputPayload::success_json(&response, "serialize memory_get result")
    }
}
