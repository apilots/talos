//! Typed Git placement and saved checkout projections for the Worker transport.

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
        GitPlacement::CreateWorktree { base_ref } => {
            Placement::CreateWorktree(pb::GitCreateWorktree { base_ref })
        }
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
            base_ref: value.base_ref,
        },
        Placement::BindWorktree(checkout) => GitPlacement::BindWorktree {
            checkout: checkout.into(),
        },
    })
}

pub fn encode_worktree_binding(
    value: talos_types::SessionWorktreeBinding,
) -> TalosResult<pb::WorktreeBinding> {
    Ok(pb::WorktreeBinding {
        checkout_root: path(value.checkout_root)?,
        git_directory: path(value.git_directory)?,
        git_common_directory: path(value.git_common_directory)?,
    })
}

pub fn decode_worktree_binding(
    value: pb::WorktreeBinding,
) -> TalosResult<talos_types::SessionWorktreeBinding> {
    Ok(talos_types::SessionWorktreeBinding {
        checkout_root: value.checkout_root.into(),
        git_directory: value.git_directory.into(),
        git_common_directory: value.git_common_directory.into(),
    })
}

pub fn encode_git_checkout_result(
    value: talos_types::GitCheckoutResponse,
) -> pb::GitCheckoutResult {
    use talos_types::GitBranchKind;
    pb::GitCheckoutResult {
        checkout: value.checkout.map(|checkout| pb::GitCheckoutContext {
            current_branch: checkout.current_branch,
            checkout_root: checkout.checkout_root,
            branches: checkout
                .branches
                .into_iter()
                .map(|branch| pb::GitBranchRef {
                    full_ref: branch.full_ref,
                    name: branch.name,
                    kind: match branch.kind {
                        GitBranchKind::Local => pb::GitBranchKind::Local,
                        GitBranchKind::RemoteTracking => pb::GitBranchKind::RemoteTracking,
                    } as i32,
                })
                .collect(),
        }),
    }
}

pub fn decode_git_checkout_result(
    value: pb::GitCheckoutResult,
) -> TalosResult<talos_types::GitCheckoutResponse> {
    use talos_types::{GitBranchKind, GitBranchRef, GitCheckoutContext, GitCheckoutResponse};
    let Some(checkout) = value.checkout else {
        return Ok(GitCheckoutResponse { checkout: None });
    };
    let branches = checkout
        .branches
        .into_iter()
        .map(|branch| {
            let kind = match pb::GitBranchKind::try_from(branch.kind).map_err(|_| invalid())? {
                pb::GitBranchKind::Local => GitBranchKind::Local,
                pb::GitBranchKind::RemoteTracking => GitBranchKind::RemoteTracking,
                pb::GitBranchKind::Unspecified => return Err(invalid()),
            };
            Ok(GitBranchRef {
                full_ref: branch.full_ref,
                name: branch.name,
                kind,
            })
        })
        .collect::<TalosResult<Vec<_>>>()?;
    Ok(GitCheckoutResponse {
        checkout: Some(GitCheckoutContext {
            current_branch: checkout.current_branch,
            checkout_root: checkout.checkout_root,
            branches,
        }),
    })
}
