//! Typed projections for the control-plane data read by a remote Harness.

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AgentCaller, FileInfo, FileScope};

pub(crate) fn validate_scope(scope: &FileScope) -> TalosResult<()> {
    if matches!(scope, FileScope::Project { project_id } if project_id.is_empty()) {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn validate_tool_file(value: &FileInfo) -> TalosResult<()> {
    if value.file_id.is_empty() || value.original_filename.is_empty() || value.mime_type.is_empty()
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn validate_caller(value: &AgentCaller) -> TalosResult<()> {
    if value.session_id.is_empty() || value.turn_id.is_empty() || value.agent_id.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

pub fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Agent Session data RPC payload is invalid",
    )
}
