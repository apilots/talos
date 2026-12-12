//! Typed worktree API projections shared by direct and outbound Worker ingress.
use super::{environment_pb as wire, harness_pb};
use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::*;

pub use crate::generated_pb_codecs::{
    decode_worker_worktree_operation as decode_worktree_request,
    encode_worker_worktree_operation as encode_worktree_request,
};

pub fn encode_worktree_update(
    update: WorktreeUpdate,
) -> TalosResult<pb::worktree_operation_response::Update> {
    use pb::worktree_operation_response::Update;
    Ok(match update {
        WorktreeUpdate::Notice(notice) => Update::Notice(harness_pb::encode_git_placement(notice)),
        WorktreeUpdate::Completed(result) => {
            Update::Completed(crate::generated_pb_codecs::encode_worktree_result(result)?)
        }
    })
}

pub fn decode_worktree_update(
    update: pb::WorktreeOperationResponse,
) -> TalosResult<WorktreeUpdate> {
    use pb::worktree_operation_response::Update;
    Ok(match update.update.ok_or_else(wire::invalid)? {
        Update::Notice(notice) => WorktreeUpdate::Notice(harness_pb::decode_git_placement(notice)?),
        Update::Completed(result) => {
            WorktreeUpdate::Completed(crate::generated_pb_codecs::decode_worktree_result(result)?)
        }
        Update::Failure(failure) => return Err(crate::error_pb::decode_failure(failure)?),
    })
}
