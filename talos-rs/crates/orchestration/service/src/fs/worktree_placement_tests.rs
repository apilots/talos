use super::*;

pub(in crate::fs::worktree) async fn repository(path: &Path) {
    tokio::fs::create_dir_all(path).await.unwrap();
    git(path, &["init", "--initial-branch=main", "--template="])
        .await
        .unwrap();
    tokio::fs::write(path.join("source"), "original")
        .await
        .unwrap();
    git(path, &["add", "source"]).await.unwrap();
    git(
        path,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "Initial",
        ],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn new_worktree_has_a_named_branch_under_worker_home_and_reuses_operation() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let repo = parent.join("repo");
    let home = parent.join(".talos");
    repository(&repo).await;
    git(&repo, &["branch", "feature/base"]).await.unwrap();
    tokio::fs::write(repo.join("source"), "uncommitted")
        .await
        .unwrap();
    let operation_id = uuid::Uuid::new_v4();
    let placement = GitPlacement::CreateWorktree {
        base_ref: Some("refs/heads/feature/base".into()),
    };
    let first = place(&home, &repo, None, operation_id, placement.clone())
        .await
        .unwrap();
    let retry = place(&home, &repo, None, operation_id, placement)
        .await
        .unwrap();
    assert_eq!(first, retry);
    assert_eq!(
        first.checkout_root,
        home.join("worktrees")
            .join(operation_id.simple().to_string())
    );
    assert_eq!(
        git(&first.checkout_root, &["branch", "--show-current"])
            .await
            .unwrap()
            .trim_end(),
        format!("talos/{}", operation_id.simple())
    );
    assert_eq!(
        git(&repo, &["branch", "--show-current"])
            .await
            .unwrap()
            .trim_end(),
        "main"
    );
    assert_eq!(
        tokio::fs::read_to_string(repo.join("source"))
            .await
            .unwrap(),
        "uncommitted"
    );
    assert_eq!(
        tokio::fs::read_to_string(first.checkout_root.join("source"))
            .await
            .unwrap(),
        "original"
    );
}

#[tokio::test]
async fn named_branch_retries_only_its_own_successful_worker_operation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    repository(&repo).await;
    let operation = uuid::Uuid::new_v4();
    let placement = GitPlacement::CreateBranch {
        name: "feature/retry".into(),
        base_ref: Some("refs/heads/main".into()),
    };
    place(&root, &repo, None, operation, placement.clone())
        .await
        .unwrap();
    place(&root, &repo, None, operation, placement.clone())
        .await
        .unwrap();
    let err = place(&root, &repo, None, uuid::Uuid::new_v4(), placement)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn branch_checkout_refuses_occupied_branches_without_switching_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    repository(&repo).await;
    place(
        &root,
        &repo,
        None,
        uuid::Uuid::new_v4(),
        GitPlacement::CreateBranch {
            name: "feature/task".into(),
            base_ref: None,
        },
    )
    .await
    .unwrap();
    let linked = root.join("linked");
    git(
        &repo,
        &["worktree", "add", linked.to_str().unwrap(), "main"],
    )
    .await
    .unwrap();
    let error = place(
        &root,
        &repo,
        None,
        uuid::Uuid::new_v4(),
        GitPlacement::CheckoutBranch {
            name: "main".into(),
        },
    )
    .await
    .unwrap_err();
    assert!(error.is_code(ErrorCode::Conflict));
    assert_eq!(
        git(&repo, &["branch", "--show-current"])
            .await
            .unwrap()
            .trim_end(),
        "feature/task"
    );
}
