use async_trait::async_trait;
use serde_json::Value;
use talos_error::TalosResult;
use talos_types::talos::TalosContentItem;

use crate::runtimes::fs_search::{run, GrepFilesRequest};
use crate::spec::ToolBehaviorFlags;
use crate::{decode_tool_input, json_schema_for, Tool, ToolContext, ToolOutputPayload};
use talos_tools_sandbox::ToolSandboxOperationKind;

pub struct GrepTool;

#[async_trait]
impl Tool for GrepTool {
    tool_names!("Grep", internal = "grep");

    fn description(&self) -> &str {
        "A powerful search tool built on ripgrep.\n\nUsage:\n- Always use Grep for search tasks instead of shell grep or rg.\n- Supports full regex syntax.\n- Filter files with glob patterns.\n- Output modes: content, files_with_matches, or count.\n- Use multiline=true for cross-line patterns.\n- After Grep narrows candidate files, switch to Read for detailed inspection."
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_for::<GrepFilesRequest>())
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::read_only_parallel()
    }

    fn sandbox_operation(&self) -> Option<ToolSandboxOperationKind> {
        Some(ToolSandboxOperationKind::SpawnProcess)
    }

    output_budget!(64 * 1024, preview_lines = 100, persist = false);

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request: GrepFilesRequest = decode_tool_input(input, "Grep")?;
        let response = run(&request, &context).await?;
        let item = TalosContentItem::from(&response);
        ToolOutputPayload::success_json_with_content_items(
            &response,
            "serialize Grep response",
            vec![item],
        )
    }
}

#[cfg(test)]
#[path = "grep_tests.rs"]
mod tests;
