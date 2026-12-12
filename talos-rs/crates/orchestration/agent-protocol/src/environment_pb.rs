//! Projections of the existing environment DTOs; no JSON business envelopes.
pub use crate::generated_pb_codecs::{
    decode_model_catalog as decode_catalog, decode_preview_result as decode_preview_content,
    decode_project_directory_status as decode_status, decode_workspace_info as decode_workspace,
    encode_model_catalog as encode_catalog, encode_preview_operation as encode_preview_read,
    encode_preview_result as encode_preview_content,
    encode_project_directory_status as encode_status, encode_workspace_info as encode_workspace,
};

pub use crate::environment_agents_pb::*;
pub use crate::environment_browser_pb::*;
pub use crate::environment_config_pb::*;
pub use crate::environment_docs_pb::*;
pub use crate::environment_plugins_pb::*;
pub use crate::environment_skills_pb::*;
#[path = "environment_worktree_pb.rs"]
mod worktree;
use crate::{generated_pb_codecs as gen, WorkerEnvironmentContext};
use agent_pb as pb;
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;
pub use worktree::{
    decode_git_checkout_result, decode_worktree_binding, decode_worktree_placement,
    encode_git_checkout_result, encode_worktree_binding, encode_worktree_placement,
};

pub fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Worker environment RPC payload is invalid",
    )
}
pub fn path(value: PathBuf) -> TalosResult<String> {
    value.into_os_string().into_string().map_err(|_| invalid())
}
pub(crate) fn validate_context(value: &WorkerEnvironmentContext) -> TalosResult<()> {
    if value.user_id.trim().is_empty()
        || value
            .workspace_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
    {
        return Err(invalid());
    }
    Ok(())
}
pub(crate) fn validate_workspace(value: &WorkspaceInfoResponse) -> TalosResult<()> {
    if value.workspace_id.trim().is_empty()
        || value.root_prefix.is_empty()
        || value.user_workspace_dir.is_empty()
    {
        return Err(invalid());
    }
    Ok(())
}
pub fn decode_context(
    value: Option<pb::WorkerEnvironmentContext>,
) -> TalosResult<WorkerEnvironmentContext> {
    let value = value.ok_or_else(invalid)?;
    validate_context(&value)?;
    Ok(value)
}
pub fn encode_validated(value: PathBuf) -> TalosResult<pb::ValidatedDirectory> {
    Ok(pb::ValidatedDirectory {
        directory: path(value)?,
    })
}
pub fn decode_validated(value: pb::ValidatedDirectory) -> TalosResult<PathBuf> {
    Ok(value.directory.into())
}
pub fn directory(value: Option<pb::ProjectDirectoryParams>) -> TalosResult<PathBuf> {
    Ok(value.ok_or_else(invalid)?.directory.into())
}

pub use super::environment_oauth_pb::*;

pub fn decode_preview_read(
    value: Option<pb::PreviewOperation>,
) -> TalosResult<talos_types::WorkerPreviewRequest> {
    gen::decode_preview_operation(value.ok_or_else(invalid)?)
}

#[cfg(test)]
#[path = "environment_pb_tests.rs"]
mod tests;
