use async_trait::async_trait;
use serde_json::Value;
use talos_error::{TalosError, TalosResult};
use talos_types::talos::TalosContentItem;

use crate::r#trait::json_schema_with_required;
use crate::runtimes::fs_read::{read_image, requested_file_system_access, run, ReadFileRequest};
use crate::spec::ToolBehaviorFlags;
use crate::{Tool, ToolContext, ToolOutputPayload};
use talos_tools_sandbox::{RequestedFileSystemAccess, ToolSandboxOperationKind};

pub struct ReadTool;

#[async_trait]
impl Tool for ReadTool {
    tool_names!("Read", internal = "read");

    fn description(&self) -> &str {
        "Read a file from the local filesystem.\n\nUsage:\n- The file_path parameter may be absolute or workspace-relative.\n- By default, read from the beginning of the file; use offset and limit when you only need a specific section.\n- Line offsets start at 1. Large files support bounded line ranges; use byte_offset/max_bytes for long single lines or the returned nextByteOffset cursor. Byte ranges cannot be combined with line offset/limit.\n- This tool reads files only, not directories. If you need path expansion or directory shape, use Glob first.\n- This tool can read images, PDFs, and Jupyter notebooks when supported.\n- Re-reading an unchanged file with the same arguments is low value; only do it when you need different line ranges or changed state."
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_with_required::<ReadFileRequest>(&["path"]))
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
        requested_file_system_access(&parse_read_request(input)?, context)
    }

    output_budget!(64 * 1024, preview_lines = 200, persist = false);

    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        parse_read_request(input)?;
        Ok(())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request = parse_read_request(&input)?;
        if let Some(image) = read_image(&request, &context).await? {
            let files = context
                .image_store()?
                .save(context.user_id(), vec![image])
                .await?;
            let [file] = files.as_slice() else {
                return Err(TalosError::internal(
                    "Image storage returned an invalid file count.",
                ));
            };
            let item = TalosContentItem::Image {
                file_id: file.file_id.clone(),
                mime_type: file.mime_type.clone(),
                label: file.original_filename.clone(),
            };
            return ToolOutputPayload::success_json_with_content_items(
                &item,
                "encode image reference",
                vec![item.clone()],
            );
        }
        let result = run(&request, &context).await?;
        ToolOutputPayload::success_json_with_content_items(
            &result,
            "serialize read response",
            vec![TalosContentItem::FileRead {
                path: result.path.clone(),
                offset: result.offset,
                limit: result.limit,
                total_lines: result.total_lines,
                next_byte_offset: result.next_byte_offset,
                content: result.content.clone(),
                truncated: result.truncated,
            }],
        )
    }
}

fn parse_read_request(input: &Value) -> TalosResult<ReadFileRequest> {
    if (input.get("byte_offset").is_some() || input.get("max_bytes").is_some())
        && (input.get("offset").is_some() || input.get("limit").is_some())
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Byte ranges and line ranges cannot be combined.",
        ));
    }
    let request: ReadFileRequest = crate::decode_tool_request(input.clone(), "read")?;
    request.validate(talos_error::ErrorCode::InvalidRequest)?;
    Ok(request)
}

#[cfg(test)]
#[path = "read_tests.rs"]
mod tests;
