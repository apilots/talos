//! Remove the operation-pinned checkout and optionally its safely deletable branch.
use super::{git, linked_checkout, ErrorCode, TalosError, TalosResult, WorktreeRemoval};
use std::path::Path;

pub(super) async fn remove(
    common: &Path,
    target: &WorktreeRemoval,
    delete_branch: bool,
    force_discard: bool,
) -> TalosResult<()> {
    if delete_branch && target.branch.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "This detached worktree has no branch to delete.",
        ));
    }
    let registered = git(
        common,
        &["--git-dir=.", "worktree", "list", "--porcelain", "-z"],
    )
    .await?;
    let path = target.binding.checkout_root.to_string_lossy();
    let registered = registered
        .split('\0')
        .any(|field| field.strip_prefix("worktree ") == Some(path.as_ref()));
    if registered {
        if target.binding.checkout_root.exists()
            && linked_checkout(&target.binding.checkout_root).await? != target.binding
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "The removal target changed.",
            ));
        }
        let mut args = vec![
            "--git-dir=.",
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "remove",
        ];
        if force_discard {
            args.push("--force");
        }
        args.push("--");
        args.push(path.as_ref());
        git(common, &args).await?;
    } else if target.binding.checkout_root.exists() {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "The checkout is no longer a registered worktree.",
        ));
    }
    if delete_branch {
        let reference = format!("refs/heads/{}", target.branch);
        if !git(
            common,
            &[
                "--git-dir=.",
                "for-each-ref",
                "--format=%(refname)",
                &reference,
            ],
        )
        .await?
        .trim()
        .is_empty()
        {
            let delete_flag = if force_discard { "-D" } else { "-d" };
            git(
                common,
                &["--git-dir=.", "branch", delete_flag, "--", &target.branch],
            )
            .await
            .map_err(|error| {
                TalosError::from_source(
                    error.error_code(),
                    "The worktree was removed, but its branch could not be safely deleted.",
                    error,
                )
            })?;
        }
    }
    Ok(())
}
