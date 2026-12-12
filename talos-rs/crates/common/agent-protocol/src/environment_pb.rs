//! Projections of the existing environment DTOs; no JSON business envelopes.
pub use crate::environment_browser_pb::*;
pub use crate::environment_config_pb::*;
pub use crate::environment_docs_pb::*;
#[path = "environment_worktree_pb.rs"]
mod worktree;
use crate::WorkerEnvironmentContext;
use agent_pb as pb;
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;
pub use worktree::{
    decode_worktree_binding, decode_worktree_placement, encode_worktree_binding,
    encode_worktree_placement,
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
    crate::valid_environment_context(&value)
        .then_some(value)
        .ok_or_else(invalid)
}
pub fn encode_validated(value: PathBuf) -> TalosResult<pb::ValidatedDirectory> {
    Ok(pb::ValidatedDirectory {
        directory: path(value)?,
    })
}
pub fn decode_validated(value: pb::ValidatedDirectory) -> TalosResult<PathBuf> {
    Ok(value.directory.into())
}
// Fail this call before an oversized native transcript or task preview reaches Connect.
pub fn encode_session_activity_result(
    value: SessionActivityResponse,
) -> TalosResult<pb::SessionActivityResult> {
    use prost::Message;
    let result = crate::generated_pb_codecs::encode_session_activity_result(value)?;
    if result.encoded_len() > crate::MAX_EXECUTION_PAGE_BYTES {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session activity exceeds the Worker response size limit.",
        ));
    }
    Ok(result)
}

pub fn encode_list_models_params(agent_id: Option<String>) -> TalosResult<pb::ModelListParams> {
    Ok(pb::ModelListParams { agent_id })
}
pub fn decode_list_models_params(
    value: Option<pb::ModelListParams>,
) -> TalosResult<Option<String>> {
    Ok(value.ok_or_else(invalid)?.agent_id)
}
pub fn encode_directory(value: PathBuf) -> TalosResult<pb::ProjectDirectoryParams> {
    Ok(pb::ProjectDirectoryParams {
        directory: path(value)?,
    })
}
pub fn directory(value: Option<pb::ProjectDirectoryParams>) -> TalosResult<PathBuf> {
    Ok(value.ok_or_else(invalid)?.directory.into())
}

pub use super::environment_oauth_pb::*;

#[cfg(test)]
#[path = "environment_pb_tests.rs"]
mod tests;
