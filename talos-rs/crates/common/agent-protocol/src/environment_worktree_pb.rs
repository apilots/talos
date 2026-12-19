//! Typed Git placement and saved checkout projections for the Worker transport.

pub use crate::generated_pb_codecs::{decode_worktree_binding, encode_worktree_binding};

use super::{invalid, path, pb};
use talos_error::TalosResult;

pub fn encode_worktree_placement(
    placement: talos_types::GitPlacement,
) -> TalosResult<pb::PlaceGitCheckoutParams> {
    use pb::place_git_checkout_params::Placement;
    use talos_types::GitPlacement;
    let placement = match placement {
        GitPlacement::CheckoutBranch { name } => Placement::CheckoutBranch(name),
        GitPlacement::CreateBranch { name, base_ref } => {
            Placement::CreateBranch(pb::GitCreateBranch { name, base_ref })
        }
        GitPlacement::CreateWorktree {
            base_ref,
            branch_name,
            task_input,
        } => Placement::CreateWorktree(pb::GitCreateWorktree {
            base_ref,
            branch_name,
            task_input,
        }),
        GitPlacement::BindWorktree { checkout } => Placement::BindWorktree(path(checkout)?),
    };
    Ok(pb::PlaceGitCheckoutParams {
        placement: Some(placement),
    })
}

pub fn decode_worktree_placement(
    value: pb::PlaceGitCheckoutParams,
) -> TalosResult<talos_types::GitPlacement> {
    use pb::place_git_checkout_params::Placement;
    use talos_types::GitPlacement;
    Ok(match value.placement.ok_or_else(invalid)? {
        Placement::CheckoutBranch(name) => GitPlacement::CheckoutBranch { name },
        Placement::CreateBranch(value) => GitPlacement::CreateBranch {
            name: value.name,
            base_ref: value.base_ref,
        },
        Placement::CreateWorktree(value) => GitPlacement::CreateWorktree {
            branch_name: value.branch_name,
            task_input: value.task_input,
            base_ref: value.base_ref,
        },
        Placement::BindWorktree(checkout) => GitPlacement::BindWorktree {
            checkout: checkout.into(),
        },
    })
}
