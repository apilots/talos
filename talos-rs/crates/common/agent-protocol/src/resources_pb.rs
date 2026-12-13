//! Typed projections for the control-plane data read by a remote Harness.

use agent_pb as pb;
use std::str::FromStr;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AgentCaller, AgentPath, AgentTarget, FileInfo, FileScope};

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

pub(crate) fn encode_target(value: AgentTarget) -> Option<pb::AgentTarget> {
    let target = match value {
        AgentTarget::DirectChild { name } => pb::agent_target::Target::DirectChildName(name),
        AgentTarget::Descendant { path } => {
            pb::agent_target::Target::DescendantPath(path.as_str().to_string())
        }
    };
    Some(pb::AgentTarget {
        target: Some(target),
    })
}

pub(crate) fn decode_target(value: Option<pb::AgentTarget>) -> TalosResult<AgentTarget> {
    match value.and_then(|value| value.target).ok_or_else(invalid)? {
        pb::agent_target::Target::DirectChildName(name) if !name.is_empty() => {
            Ok(AgentTarget::DirectChild { name })
        }
        pb::agent_target::Target::DescendantPath(path) => Ok(AgentTarget::Descendant {
            path: AgentPath::from_str(&path)?,
        }),
        _ => Err(invalid()),
    }
}

pub fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Agent Session data RPC payload is invalid",
    )
}

#[cfg(test)]
#[path = "resources_pb_tests.rs"]
mod tests;
