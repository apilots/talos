use async_trait::async_trait;
use serde_json::Value;
use talos_error::TalosResult;
use talos_types::talos::TalosContentItem;

use crate::runtimes::fs_glob::{requested_file_system_access, run, GlobFilesRequest};
use crate::spec::ToolBehaviorFlags;
use crate::{json_schema_for, Tool, ToolContext, ToolOutputPayload};
use talos_tools_sandbox::{RequestedFileSystemAccess, ToolSandboxOperationKind};

pub struct GlobTool;

#[async_trait]
impl Tool for GlobTool {
    tool_names!("Glob", internal = "glob");

    fn description(&self) -> &str {
        "Find files by name or path pattern.\n\nUsage:\n- Use Glob for file discovery instead of shell find. Use a direct path check if you only need to verify whether an exact path exists.\n- Glob walks the directory tree under path. A broad search root can be expensive even with a specific pattern.\n- Results are sorted and paginated.\n- Default noisy directories such as .git, node_modules, target, dist, and build are skipped."
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_for::<GlobFilesRequest>())
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::read_only_parallel()
    }

    fn sandbox_operation(&self) -> Option<ToolSandboxOperationKind> {
        Some(ToolSandboxOperationKind::FileSystem)
    }

    fn requested_file_system_access(
        &self,
        input: &Value,
        context: &ToolContext,
    ) -> TalosResult<Vec<RequestedFileSystemAccess>> {
        let request: GlobFilesRequest = crate::decode_tool_request(input.clone(), "Glob")?;
        requested_file_system_access(&request, context)
    }

    output_budget!(32 * 1024, preview_lines = 100, persist = false);

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request: GlobFilesRequest = crate::decode_tool_input(input, "Glob")?;
        let response = run(&request, &context).await?;
        let item = TalosContentItem::from(&response);
        ToolOutputPayload::success_json_with_content_items(
            &response,
            "serialize Glob response",
            vec![item],
        )
    }
}

#[cfg(test)]
#[path = "glob_tests.rs"]
mod tests;
