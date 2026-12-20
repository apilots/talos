pub mod bash;
pub mod fs_diff;
pub mod fs_edit;
pub mod fs_glob;
pub mod fs_read;
pub mod fs_search;
pub mod fs_write;
pub mod task_state_runtime;
pub mod task_state_types;
pub mod web_common;
pub mod web_fetch;
pub mod web_search;

use std::path::{Path, PathBuf};
use std::{collections::BTreeMap, env};

use talos_config::resolve_runtime_path;
use talos_error::{TalosError, TalosResult};
use talos_tools_sandbox::{
    filter_inherited_tool_environment, AbsolutePathBuf, FileSystemOperation,
    RequestedFileSystemAccess, TalosSandboxError,
};

use crate::worker_environment::ToolSearchPath;
use crate::ToolContext;

pub(crate) fn expand_workspace_dir(workspace_dir: &str) -> PathBuf {
    resolve_runtime_path(workspace_dir)
}

fn unavailable_checkout_error() -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::Conflict,
        "The Session worktree is unavailable. Rebind or unbind it before using this directory.",
    )
}

pub(crate) fn resolve_base_dir(context: &ToolContext) -> TalosResult<PathBuf> {
    if context.unavailable_checkout().is_some() {
        return Err(unavailable_checkout_error());
    }
    if let Some(project_root) = context.project_root() {
        return Ok(project_root);
    }

    if let Some(config) = context.kernel_config() {
        let workspace_dir = config.workspace_dir.trim();
        if !workspace_dir.is_empty() {
            return Ok(expand_workspace_dir(workspace_dir));
        }
    }

    Err(TalosError::new(
        talos_error::ErrorCode::ToolExecutionFailed,
        "no project root is configured for this tool invocation".to_string(),
    ))
}

pub(crate) fn resolve_path(base_dir: &Path, raw_path: &str) -> PathBuf {
    let path = PathBuf::from(raw_path);
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}

// File tools accept the legacy file_path alias while preferring an explicit path.
macro_rules! file_request_paths {
    ($($request:ty),+ $(,)?) => {
        $(impl $request {
            fn required_path(&self, code: talos_error::ErrorCode) -> TalosResult<&str> {
                self.path.as_deref().or(self.file_path.as_deref())
                    .ok_or_else(|| TalosError::new(code, "path is required"))
            }
        })+
    };
}

file_request_paths!(
    fs_read::ReadFileRequest,
    fs_write::WriteFileRequest,
    fs_edit::EditFileRequest
);

pub(crate) fn requested_fs_access(
    operation: FileSystemOperation,
    path: AbsolutePathBuf,
    invalid_message: &'static str,
) -> TalosResult<Vec<RequestedFileSystemAccess>> {
    let access = RequestedFileSystemAccess::new(operation, vec![path]).map_err(|error| {
        if invalid_message.is_empty() {
            TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                error.to_string(),
            )
        } else {
            TalosError::from_source(
                talos_error::ErrorCode::ToolExecutionFailed,
                invalid_message,
                error,
            )
        }
    })?;
    Ok(vec![access])
}

pub(crate) fn search_results_item(
    query: &str,
    matches: &[talos_types::talos::TalosToolSearchMatch],
    offset: usize,
    limit: usize,
    total_matches: usize,
    more_available: bool,
    partial: bool,
) -> talos_types::talos::TalosContentItem {
    talos_types::talos::TalosContentItem::SearchResults {
        query: Some(query.to_owned()),
        matches: matches.to_vec(),
        offset,
        limit,
        total_matches: Some(total_matches),
        more_available,
        partial,
    }
}

pub(crate) fn process_environment(path: &ToolSearchPath) -> TalosResult<BTreeMap<String, String>> {
    let mut environment =
        filter_inherited_tool_environment(env::vars_os().filter_map(|(name, value)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        }));
    environment.retain(|name, _| {
        !name.to_ascii_uppercase().starts_with("TALOS_") && !name.eq_ignore_ascii_case("ZDOTDIR")
    });
    path.apply_environment(&mut environment)?;
    Ok(environment)
}

/// Project sandbox failures once for filesystem and process tools. Preserve
/// policy metadata, but keep provider reasons and resolved paths in the source.
pub(crate) fn map_sandbox_error(error: TalosSandboxError) -> TalosError {
    let public = match &error {
        TalosSandboxError::FileSystemAccessDenied { .. }
        | TalosSandboxError::SandboxBypassDenied
        | TalosSandboxError::Permission(_) => TalosError::new(
            talos_error::ErrorCode::PermissionDenied,
            "The sandbox denied this tool operation. Check the granted permissions.",
        ),
        TalosSandboxError::UnsupportedPlatform
        | TalosSandboxError::ProviderUnavailable { .. }
        | TalosSandboxError::UnsupportedCapability { .. } => TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "The configured sandbox cannot support this tool operation.",
        ),
        TalosSandboxError::SandboxSetupFailed { .. } => TalosError::internal(
            "The sandbox could not be initialized; technical details were withheld.",
        ),
        TalosSandboxError::SandboxExecutionFailed { .. } => TalosError::internal(
            "The sandbox could not execute this tool; technical details were withheld.",
        ),
        TalosSandboxError::FileSystemOperationFailed { .. } => TalosError::internal(
            "The sandbox filesystem operation failed; technical details were withheld.",
        ),
        TalosSandboxError::InvalidLocalExecutionContext => TalosError::internal(
            "The tool execution context is invalid; technical details were withheld.",
        ),
    };
    public.with_source(error)
}

#[cfg(test)]
#[path = "runtimes_tests.rs"]
mod tests;
