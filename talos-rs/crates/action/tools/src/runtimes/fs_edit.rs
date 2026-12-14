use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_error::{TalosError, TalosResult};

use crate::runtimes::fs_read::{normalize_existing_tool_path, resolve_tool_path};
use crate::runtimes::fs_write::ensure_read_state_is_fresh;
use crate::runtimes::map_sandbox_error;
use crate::ToolContext;
use talos_tools_sandbox::{FileSystemOperation, RequestedFileSystemAccess};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EditFileRequest {
    /// Absolute path or workspace-relative path to the file to edit.
    #[schemars(required)]
    pub path: Option<String>,
    /// Legacy alias for path.
    #[serde(default)]
    pub file_path: Option<String>,
    /// Legacy alias for old_string.
    #[serde(default)]
    pub find: Option<String>,
    /// Exact text to replace.
    #[schemars(required)]
    pub old_string: Option<String>,
    /// Legacy alias for new_string.
    #[serde(default)]
    pub replace: Option<String>,
    /// Replacement text.
    #[schemars(required)]
    pub new_string: Option<String>,
    /// Replace all occurrences instead of requiring a single exact match.
    #[serde(default)]
    pub replace_all: bool,
}

impl EditFileRequest {
    pub(crate) fn validated(
        &self,
        code: talos_error::ErrorCode,
    ) -> TalosResult<(&str, &str, &str)> {
        let raw_path = self.required_path(code)?;
        let old_string = self
            .find
            .as_deref()
            .or(self.old_string.as_deref())
            .ok_or_else(|| TalosError::new(code, "find/old_string is required"))?;
        let new_string = self
            .replace
            .as_deref()
            .or(self.new_string.as_deref())
            .ok_or_else(|| TalosError::new(code, "replace/new_string is required"))?;
        if old_string == new_string {
            return Err(TalosError::new(
                code,
                "old_string and new_string must differ",
            ));
        }
        Ok((raw_path, old_string, new_string))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditFileResult {
    pub path: String,
    pub replacements: usize,
    pub original_file: String,
    pub updated_file: String,
    pub structured_patch: String,
}

pub fn requested_file_system_access(
    request: &EditFileRequest,
    context: &ToolContext,
) -> TalosResult<Vec<RequestedFileSystemAccess>> {
    let raw_path = request.required_path(talos_error::ErrorCode::InvalidRequest)?;
    let path = normalize_existing_tool_path(&resolve_tool_path(raw_path, context)?)?;
    crate::runtimes::requested_fs_access(FileSystemOperation::Write, path, "")
}

pub async fn run(request: &EditFileRequest, context: &ToolContext) -> TalosResult<EditFileResult> {
    let (raw_path, old_string, new_string) =
        request.validated(talos_error::ErrorCode::ToolExecutionFailed)?;

    let path = resolve_tool_path(raw_path, context)?;
    let file_system = context.sandbox_file_system()?;
    let original_file = file_system
        .read_to_string(&path)
        .await
        .map_err(map_sandbox_error)?;
    ensure_read_state_is_fresh(&path, &original_file, context)?;

    let replacements = original_file.matches(old_string).count();
    if replacements == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            format!("target text not found in `{}`", path.display()),
        ));
    }
    if replacements > 1 && !request.replace_all {
        return Err(TalosError::new(talos_error::ErrorCode::ToolExecutionFailed, format!(
            "target text matched {} times in `{}`; set replace_all=true or provide a more specific old_string",
            replacements,
            path.display()
        )));
    }

    let updated = if request.replace_all {
        original_file.replace(old_string, new_string)
    } else {
        original_file.replacen(old_string, new_string, 1)
    };

    file_system
        .write(&path, updated.as_bytes())
        .await
        .map_err(map_sandbox_error)?;
    context
        .read_file_state()
        .record_mutation_content(path.clone(), &updated);

    Ok(EditFileResult {
        path: path.display().to_string(),
        replacements: if request.replace_all { replacements } else { 1 },
        original_file: original_file.clone(),
        updated_file: updated,
        structured_patch: format!("@@ find\n-{}\n@@ replace\n+{}", old_string, new_string),
    })
}
