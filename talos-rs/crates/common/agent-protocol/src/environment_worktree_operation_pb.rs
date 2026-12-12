//! Typed worktree API projections shared by direct and outbound Worker ingress.
use super::{environment_pb as wire, harness_pb};
use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::*;

pub fn encode_worktree_request(
    request: WorktreeRequest,
) -> TalosResult<pb::WorkerWorktreeOperation> {
    use pb::worker_worktree_operation::Action;
    let action = match request.command {
        WorktreeCommand::Read => Action::Read(true),
        WorktreeCommand::Verify => Action::Verify(true),
        WorktreeCommand::List => Action::List(true),
        WorktreeCommand::Place { placement } => {
            Action::Place(wire::encode_worktree_placement(placement)?)
        }
        WorktreeCommand::Remove {
            checkout,
            delete_branch,
        } => Action::Remove(pb::RemoveWorktree {
            checkout: wire::path(checkout)?,
            delete_branch,
        }),
    };
    Ok(pb::WorkerWorktreeOperation {
        session_id: request.session_id,
        operation_id: request.operation_id,
        directory: request.directory.map(wire::path).transpose()?,
        caller: request.caller.map(|caller| pb::AgentCaller {
            session_id: caller.session_id,
            turn_id: caller.turn_id,
            agent_id: caller.agent_id,
        }),
        action: Some(action),
    })
}

pub fn decode_worktree_request(
    request: pb::WorkerWorktreeOperation,
) -> TalosResult<WorktreeRequest> {
    use pb::worker_worktree_operation::Action;
    let command = match request.action.ok_or_else(wire::invalid)? {
        Action::Read(true) => WorktreeCommand::Read,
        Action::Verify(true) => WorktreeCommand::Verify,
        Action::List(true) => WorktreeCommand::List,
        Action::Place(value) => WorktreeCommand::Place {
            placement: wire::decode_worktree_placement(value)?,
        },
        Action::Remove(value) => WorktreeCommand::Remove {
            checkout: value.checkout.into(),
            delete_branch: value.delete_branch,
        },
        Action::Read(false) | Action::List(false) | Action::Verify(false) => {
            return Err(wire::invalid())
        }
    };
    Ok(WorktreeRequest {
        session_id: request.session_id,
        operation_id: request.operation_id,
        directory: request.directory.map(Into::into),
        caller: request.caller.map(|caller| AgentCaller {
            session_id: caller.session_id,
            turn_id: caller.turn_id,
            agent_id: caller.agent_id,
        }),
        command,
    })
}

pub fn encode_worktree_update(
    update: WorktreeUpdate,
) -> TalosResult<pb::worktree_operation_response::Update> {
    use pb::worktree_operation_response::Update;
    Ok(match update {
        WorktreeUpdate::Notice(notice) => Update::Notice(harness_pb::encode_git_placement(notice)),
        WorktreeUpdate::Completed(result) => Update::Completed(pb::WorktreeResult {
            binding: result
                .binding
                .map(wire::encode_worktree_binding)
                .transpose()?,
            worktrees: result
                .worktrees
                .into_iter()
                .map(|entry| {
                    Ok(pb::WorktreeEntry {
                        checkout: wire::path(entry.checkout)?,
                        branch: entry.branch,
                        session_id: entry.session_id,
                    })
                })
                .collect::<TalosResult<_>>()?,
        }),
    })
}

pub fn decode_worktree_update(
    update: pb::WorktreeOperationResponse,
) -> TalosResult<WorktreeUpdate> {
    use pb::worktree_operation_response::Update;
    Ok(match update.update.ok_or_else(wire::invalid)? {
        Update::Notice(notice) => WorktreeUpdate::Notice(harness_pb::decode_git_placement(notice)?),
        Update::Completed(result) => WorktreeUpdate::Completed(WorktreeResult {
            binding: result
                .binding
                .map(wire::decode_worktree_binding)
                .transpose()?,
            worktrees: result
                .worktrees
                .into_iter()
                .map(|entry| WorktreeEntry {
                    checkout: entry.checkout.into(),
                    branch: entry.branch,
                    session_id: entry.session_id,
                })
                .collect(),
        }),
        Update::Failure(failure) => return Err(crate::error_pb::decode_failure(failure)?),
    })
}
