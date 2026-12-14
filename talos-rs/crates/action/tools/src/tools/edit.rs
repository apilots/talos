use async_trait::async_trait;
use serde_json::Value;
use talos_error::TalosResult;

use crate::r#trait::json_schema_with_required;
use crate::runtimes::fs_diff::{build_file_diff_item, FileDiffInput};
use crate::runtimes::fs_edit::{run, EditFileRequest};
use crate::spec::ToolBehaviorFlags;
use crate::{Tool, ToolContext, ToolOutputPayload};
use talos_tools_sandbox::{RequestedFileSystemAccess, ToolSandboxOperationKind};

/// Tool for editing file content with exact replacement semantics.
pub struct EditTool;

#[async_trait]
impl Tool for EditTool {
    tool_names!("Edit", alias = "edit");

    fn description(&self) -> &str {
        "Perform exact string replacements in files.\n\nUsage:\n- You must use Read at least once before editing the file.\n- old_string must match the target text exactly, including whitespace and indentation.\n- The edit fails if old_string is not unique unless replace_all=true.\n- Prefer editing existing files instead of rewriting them wholesale."
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_with_required::<EditFileRequest>(&[
            "path",
            "old_string",
            "new_string",
        ]))
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::destructive()
    }

    fn sandbox_operation(&self) -> Option<ToolSandboxOperationKind> {
        Some(ToolSandboxOperationKind::FileSystem)
    }

    fn requested_file_system_access(
        &self,
        input: &Value,
        context: &ToolContext,
    ) -> TalosResult<Vec<RequestedFileSystemAccess>> {
        crate::runtimes::fs_edit::requested_file_system_access(&parse_edit_request(input)?, context)
    }

    output_budget!(32 * 1024, preview_lines = 80, persist = false);

    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        parse_edit_request(input)?;
        Ok(())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request = parse_edit_request(&input)?;
        let result = run(&request, &context).await?;
        let diff = build_file_diff_item(FileDiffInput {
            path: &result.path,
            old_path: None,
            original: &result.original_file,
            updated: &result.updated_file,
        });
        ToolOutputPayload::success_json_with_content_items(
            &result,
            "serialize edit response",
            vec![diff],
        )
    }
}

fn parse_edit_request(input: &Value) -> TalosResult<EditFileRequest> {
    let request: EditFileRequest = crate::decode_tool_request(input.clone(), "edit")?;
    request.validated(talos_error::ErrorCode::InvalidRequest)?;
    Ok(request)
}

#[cfg(test)]
#[path = "edit_tests.rs"]
mod tests;
