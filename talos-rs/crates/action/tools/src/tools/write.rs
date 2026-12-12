use async_trait::async_trait;
use serde_json::Value;
use talos_error::TalosResult;

use crate::runtimes::fs_diff::{build_file_diff_item, FileDiffInput};
use crate::runtimes::fs_write::{requested_file_system_access, run, WriteFileRequest};
use crate::spec::ToolBehaviorFlags;
use crate::{Tool, ToolContext, ToolOutputPayload};
use talos_tools_sandbox::{RequestedFileSystemAccess, ToolSandboxOperationKind};

/// Tool for writing content to a file
pub struct WriteTool;

#[async_trait]
impl Tool for WriteTool {
    tool_names!("Write", alias = "write");

    fn description(&self) -> &str {
        "Write a file to the local filesystem.\n\nUsage:\n- This tool overwrites the target file if it already exists.\n- If this is an existing file, you must have used Read first in the current session.\n- Prefer Edit for modifying existing files; use Write for new files or complete rewrites.\n- Do not create documentation or README files unless the user explicitly requests them."
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(serde_json::json!({
            "type": "object",
            "required": ["path", "content"],
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Absolute path or workspace-relative path to the file to create or overwrite."
                },
                "file_path": {
                    "type": "string",
                    "description": "Legacy alias for path."
                },
                "content": {
                    "type": "string",
                    "description": "Full file contents to write. This replaces the entire file."
                }
            }
        }))
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags {
            destructive: true,
            ..Default::default()
        }
    }

    fn sandbox_operation(&self) -> Option<ToolSandboxOperationKind> {
        Some(ToolSandboxOperationKind::FileSystem)
    }

    fn requested_file_system_access(
        &self,
        input: &Value,
        context: &ToolContext,
    ) -> TalosResult<Vec<RequestedFileSystemAccess>> {
        let request: WriteFileRequest = crate::decode_tool_request(input.clone(), "write")?;
        requested_file_system_access(&request, context)
    }

    output_budget!(32 * 1024, preview_lines = 60, persist = false);

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request: WriteFileRequest = crate::decode_tool_input(input, "write")?;
        let result = run(&request, &context).await?;
        let diff = build_file_diff_item(FileDiffInput {
            path: &result.path,
            old_path: None,
            original: result.original_file.as_deref().unwrap_or(""),
            updated: &request.content,
        });
        ToolOutputPayload::success_json_with_content_items(
            &result,
            "serialize write response",
            vec![diff],
        )
    }
}

#[cfg(test)]
#[path = "write_tests.rs"]
mod tests;
