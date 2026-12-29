use super::*;

pub(crate) async fn repository(path: &Path) {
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
async fn new_worktree_has_a_named_branch_under_home_and_reuses_operation() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let repo = parent.join("repo");
    let home = parent.join(".talos");
    repository(&repo).await;
    git(&repo, &["branch", "feature/base"]).await.unwrap();
    tokio::fs::write(repo.join("source"), "uncommitted")
        .await
        .unwrap();
    let operation_id = format!("{}:fix-login", uuid::Uuid::new_v4());
    let checkout = target::checkout(&home.join("worktrees"), &repo, &operation_id)
        .await
        .unwrap();
    let placement = GitPlacement::CreateWorktree {
        branch_name: Some("fix-login".into()),
        base_ref: Some("refs/heads/feature/base".into()),
    };
    let first = place(&checkout, &repo, None, &operation_id, placement.clone())
        .await
        .unwrap();
    let retry = place(&checkout, &repo, None, &operation_id, placement.clone())
        .await
        .unwrap();
    assert_eq!(first, retry);
    let other = format!("{}:fix-login", uuid::Uuid::new_v4());
    assert!(place(&checkout, &repo, None, &other, placement)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert_eq!(first.checkout_root, home.join("worktrees/repo/fix-login"));
    assert_eq!(
        git(&first.checkout_root, &["branch", "--show-current"])
            .await
            .unwrap()
            .trim_end(),
        "talos/fix-login"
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
async fn explicit_slug_limit_excludes_allocator_suffix_on_replay() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let repo = home.join("repo");
    repository(&repo).await;
    let store = talos_store::SqliteExecutionStore::open(&home.join("execution.sqlite"))
        .await
        .unwrap();
    let slug = "a".repeat(48);
    let worktree_root = home.join("worktrees");
    for invalid in ["123", "bad--name", &format!("{slug}-2")] {
        assert!(
            target::allocate(&worktree_root, "talos/", &repo, Some(invalid), &store)
                .await
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest)
        );
    }
    git(&repo, &["branch", &format!("talos/{slug}")])
        .await
        .unwrap();
    let operation = target::allocate(&worktree_root, "talos/", &repo, Some(&slug), &store)
        .await
        .unwrap();
    assert_eq!(
        target::checkout(&worktree_root, &repo, &operation)
            .await
            .unwrap(),
        home.join("worktrees/repo").join(format!("{slug}-2"))
    );
}

#[tokio::test]
async fn worktree_without_an_allocated_name_is_rejected_before_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    let home = root.join(".talos");
    repository(&repo).await;
    let id = uuid::Uuid::new_v4();
    let trees = ["worktree", "list", "--porcelain"];
    let refs = ["show-ref", "--heads"];
    let before = git(&repo, &trees).await.unwrap();
    let branches = git(&repo, &refs).await.unwrap();
    assert!(
        target::checkout(&home.join("worktrees"), &repo, &id.to_string())
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest)
    );
    assert!(!home.exists());
    let checkout = root.join(id.simple().to_string());
    let error = place(
        &checkout,
        &repo,
        None,
        &id.to_string(),
        GitPlacement::CreateWorktree {
            branch_name: None,
            base_ref: None,
        },
    )
    .await
    .unwrap_err();
    assert!(error.is_code(ErrorCode::InvalidRequest));
    assert!(!checkout.exists());
    assert_eq!(git(&repo, &trees).await.unwrap(), before);
    assert_eq!(git(&repo, &refs).await.unwrap(), branches);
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
        &uuid::Uuid::new_v4().to_string(),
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
        &uuid::Uuid::new_v4().to_string(),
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
