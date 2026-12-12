//! Typed projections for the control-plane data read by a remote Harness.

pub use crate::generated_pb_codecs::{
    decode_tool_file_info as decode_tool_file, encode_agent_tree_infallible as encode_tree,
    encode_send_message_result_infallible as encode_send_result,
    encode_subagent_snapshot_infallible as encode_snapshot,
    encode_subagent_spawn_result_infallible as encode_spawn_result,
    encode_tool_file_info as encode_tool_file,
};

use agent_pb as pb;
use std::str::FromStr;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentCaller, AgentPath, AgentTarget, FileInfo, FileScope, FollowUpSubagentRequest,
    InterruptSubagentRequest, ListSubagentsRequest, SendSubagentMessageRequest,
    SpawnSubagentRequest, WaitSubagentRequest,
};

use crate::generated_pb_codecs as gen;

pub fn decode_spawn_params(
    value: Option<pb::SpawnSubagentParams>,
) -> TalosResult<SpawnSubagentRequest> {
    gen::decode_spawn_subagent_params(value.ok_or_else(invalid)?)
}

pub fn decode_send_params(
    value: Option<pb::SendSubagentMessageParams>,
) -> TalosResult<SendSubagentMessageRequest> {
    gen::decode_send_subagent_message_params(value.ok_or_else(invalid)?)
}

pub fn decode_wait_params(
    value: Option<pb::WaitSubagentParams>,
) -> TalosResult<WaitSubagentRequest> {
    gen::decode_wait_subagent_params(value.ok_or_else(invalid)?)
}

pub fn decode_interrupt_params(
    value: Option<pb::InterruptSubagentParams>,
) -> TalosResult<InterruptSubagentRequest> {
    gen::decode_interrupt_subagent_params(value.ok_or_else(invalid)?)
}

pub fn decode_follow_up_params(
    value: Option<pb::FollowUpSubagentParams>,
) -> TalosResult<FollowUpSubagentRequest> {
    gen::decode_follow_up_subagent_params(value.ok_or_else(invalid)?)
}

pub fn decode_list_params(
    value: Option<pb::ListSubagentsParams>,
) -> TalosResult<ListSubagentsRequest> {
    gen::decode_list_subagents_params(value.ok_or_else(invalid)?)
}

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

pub(crate) fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Agent Session data RPC payload is invalid",
    )
}
