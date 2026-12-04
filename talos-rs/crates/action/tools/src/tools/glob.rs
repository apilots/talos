use async_trait::async_trait;
use serde_json::Value;
use talos_error::{TalosError, TalosResult};
use talos_types::talos::TalosContentItem;

use crate::runtimes::fs_glob::{requested_file_system_access, run, GlobFilesRequest};
use crate::spec::{ToolBehaviorFlags, ToolResultPolicy};
use crate::{Tool, ToolContext, ToolOutputPayload};
use talos_tools_sandbox::{RequestedFileSystemAccess, ToolSandboxOperationKind};

pub struct GlobTool;

#[async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "Glob"
    }

    fn internal_name(&self) -> &str {
        "glob"
    }

    fn description(&self) -> &str {
        "Find files by name or path pattern.\n\nUsage:\n- Use Glob for file discovery instead of shell find. Use a direct path check if you only need to verify whether an exact path exists.\n- Glob walks the directory tree under path. A broad search root can be expensive even with a specific pattern.\n- Results are sorted and paginated.\n- Default noisy directories such as .git, node_modules, target, dist, and build are skipped."
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(serde_json::json!({
            "type": "object",
            "required": ["pattern"],
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Glob pattern for file paths. Prefer a pattern relative to the search directory, such as **/*.conf for configuration files under that directory."
                },
                "path": {
                    "type": "string",
                    "description": "Start from the narrowest directory you know exists. If the target directory might be missing, use a known parent. Provide an absolute or relative path, or omit it to search the project root or configured workspace directory."
                },
                "limit": { "type": "integer", "minimum": 1 },
                "offset": { "type": "integer", "minimum": 0 }
            }
        }))
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags {
            read_only: true,
            destructive: false,
            concurrency_safe: true,
            requires_user_interaction: false,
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
        let request: GlobFilesRequest = serde_json::from_value(input.clone()).map_err(|error| {
            TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("invalid Glob arguments: {error}"),
            )
        })?;
        requested_file_system_access(&request, context)
    }

    fn result_policy(&self) -> ToolResultPolicy {
        ToolResultPolicy {
            max_inline_bytes: 32 * 1024,
            persist_large_output: false,
            preview_lines: 100,
        }
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let request: GlobFilesRequest = serde_json::from_value(input).map_err(|err| {
            TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                format!("invalid Glob arguments: {}", err),
            )
        })?;
        let response = run(&request, &context).await?;
        let structured = serde_json::to_value(&response).map_err(|err| {
            TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                format!("serialize Glob response: {}", err),
            )
        })?;
        Ok(ToolOutputPayload::success_with_content_items(
            structured,
            vec![TalosContentItem::SearchResults {
                query: Some(response.query),
                matches: response.matches,
                offset: response.offset,
                limit: response.limit,
                total_matches: Some(response.total_matches),
                more_available: response.more_available,
                partial: response.partial,
            }],
        ))
    }
}

#[cfg(test)]
#[path = "glob_tests.rs"]
mod tests;
