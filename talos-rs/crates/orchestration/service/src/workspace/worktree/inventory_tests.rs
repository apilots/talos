use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use futures_util::StreamExt;
use talos_config::{ConfigStore, GitConfig, InMemoryLlmConfigStore, WorktreeConfig};
use talos_error::ErrorCode;
use talos_store::SqliteExecutionStore;
use talos_types::{
    GitPlacement, WorktreeCommand, WorktreeInventoryState, WorktreeRequest, WorktreeUpdate,
};

use super::placement::tests::repository;
use super::{git, WorktreeService};

pub(super) async fn run_worktree(
    service: &WorktreeService,
    user: &str,
    request: WorktreeRequest,
) -> talos_error::TalosResult<talos_types::WorktreeResult> {
    let mut stream = service.execute(user.to_owned(), request);
    let mut completed = None;
    while let Some(item) = stream.next().await {
        if let WorktreeUpdate::Completed(result) = item? {
            completed = Some(result);
        }
    }
    Ok(completed.expect("worktree stream completed"))
}

async fn setup_bare_remote(root: &Path, repo: &Path) -> std::path::PathBuf {
    let bare = root.join("origin.git");
    tokio::fs::create_dir_all(&bare).await.unwrap();
    git(
        &bare,
        &["init", "--bare", "--initial-branch=main", "--template="],
    )
    .await
    .unwrap();
    git(repo, &["remote", "add", "origin", bare.to_str().unwrap()])
        .await
        .unwrap();
    git(repo, &["push", "-u", "origin", "HEAD"]).await.unwrap();
    bare
}

#[tokio::test]
async fn worktree_creation_honors_custom_prefix_custom_root_and_fetch_before_create() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("demo-repo");
    repository(&repo).await;
    let bare = setup_bare_remote(&root, &repo).await;

    // Push a new commit to the bare remote from a separate clone so fetch_before_create picks it up.
    let pusher = root.join("pusher");
    git(
        &root,
        &["clone", bare.to_str().unwrap(), pusher.to_str().unwrap()],
    )
    .await
    .unwrap();
    git(&pusher, &["config", "user.name", "Tester"])
        .await
        .unwrap();
    git(&pusher, &["config", "user.email", "tester@example.com"])
        .await
        .unwrap();
    tokio::fs::write(pusher.join("remote.txt"), "from remote\n")
        .await
        .unwrap();
    git(&pusher, &["add", "remote.txt"]).await.unwrap();
    git(
        &pusher,
        &[
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=tester@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "remote commit",
        ],
    )
    .await
    .unwrap();
    git(&pusher, &["push", "origin", "HEAD:main"])
        .await
        .unwrap();

    let custom_root = root.join("custom-wt-root");
    let config_store = Arc::new(InMemoryLlmConfigStore::new(Default::default()));
    config_store
        .save_git_config(&GitConfig {
            branch_prefix: "feat/".into(),
            ..Default::default()
        })
        .unwrap();
    config_store
        .save_worktree_config(&WorktreeConfig {
            root: Some(custom_root.to_string_lossy().into_owned()),
            fetch_before_create: true,
            ask_before_delete: true,
        })
        .unwrap();

    let store = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let service = WorktreeService::new(store, root.join(".talos")).with_config_store(config_store);

    let default_branch = git(&repo, &["branch", "--show-current"])
        .await
        .unwrap()
        .trim()
        .to_owned();
    let result = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-1".into(),
            operation_id: "op-1".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("pay-fix".into()),
                    base_ref: Some(format!("refs/remotes/origin/{default_branch}")),
                },
            },
        },
    )
    .await
    .unwrap();

    let binding = result.binding.expect("binding created");
    assert_eq!(binding.checkout_root, custom_root.join("demo-repo/pay-fix"));
    let branch = git(&binding.checkout_root, &["branch", "--show-current"])
        .await
        .unwrap();
    assert_eq!(branch.trim(), "feat/pay-fix");
    assert!(binding.checkout_root.join("remote.txt").exists());
}

#[tokio::test]
async fn inventory_lists_repos_and_safely_removes_clean_idle_worktree_keeping_branch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("my-project");
    repository(&repo).await;
    let store = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let service = WorktreeService::new(store.clone(), root.join(".talos"));

    let created = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-a".into(),
            operation_id: "op-a".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("clean-wt".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap();
    let wt_path = created.binding.unwrap().checkout_root;

    let mut titles = HashMap::new();
    titles.insert("sess-a".into(), Some("Fix payment tests".into()));

    let inv = service.list_inventory(&titles).await.unwrap();
    assert_eq!(inv.repos.len(), 1);
    assert_eq!(inv.repos[0].repo_name, "my-project");
    assert_eq!(inv.repos[0].items.len(), 1);
    let item = &inv.repos[0].items[0];
    assert_eq!(item.checkout, wt_path);
    assert_eq!(item.branch.as_deref(), Some("talos/clean-wt"));
    assert_eq!(item.state, WorktreeInventoryState::Idle);
    assert!(!item.dirty);
    assert_eq!(item.sessions.len(), 1);
    assert_eq!(item.sessions[0].title.as_deref(), Some("Fix payment tests"));

    // Refuses removing the main repository checkout
    let no_dirs = HashMap::new();
    let main_err = service
        .remove_inventory_checkout(&repo, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(main_err.is_code(ErrorCode::InvalidRequest));

    // Dirty checkout is flagged and refused
    tokio::fs::write(wt_path.join("untracked.txt"), "dirty\n")
        .await
        .unwrap();
    let dirty_inv = service.list_inventory(&titles).await.unwrap();
    assert!(dirty_inv.repos[0].items[0].dirty);
    let dirty_err = service
        .remove_inventory_checkout(&wt_path, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(dirty_err.is_code(ErrorCode::Conflict));

    // Clean checkout is removed, session unbound, Git branch preserved
    tokio::fs::remove_file(wt_path.join("untracked.txt"))
        .await
        .unwrap();
    let removed = service
        .remove_inventory_checkout(&wt_path, None, &no_dirs)
        .await
        .unwrap();
    assert!(removed.removed);
    assert_eq!(removed.branch.as_deref(), Some("talos/clean-wt"));
    assert!(!wt_path.exists());
    assert!(store
        .worktree_binding("user-1", "sess-a")
        .await
        .unwrap()
        .is_none());
    let branches = git(&repo, &["branch", "--list", "talos/clean-wt"])
        .await
        .unwrap();
    assert!(branches.contains("talos/clean-wt"));
}

#[tokio::test]
async fn inventory_remove_rejects_unmerged_detached_subdirectory_and_preserves_other_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("demo");
    repository(&repo).await;
    let store = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let service = WorktreeService::new(store.clone(), root.join(".talos"));

    // 1. Unmerged worktree is rejected when merged_into is None
    let unmerged_wt = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-unmerged".into(),
            operation_id: "op-unmerged".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("unmerged".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap()
    .checkout_root;
    tokio::fs::write(unmerged_wt.join("new.txt"), "ahead\n")
        .await
        .unwrap();
    git(&unmerged_wt, &["add", "new.txt"]).await.unwrap();
    git(
        &unmerged_wt,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "unmerged work",
        ],
    )
    .await
    .unwrap();
    let no_dirs = HashMap::new();
    let err = service
        .remove_inventory_checkout(&unmerged_wt, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert!(unmerged_wt.exists());

    // 2. Subdirectory of a linked worktree is rejected before removal
    let sub = unmerged_wt.join("nested");
    tokio::fs::create_dir_all(&sub).await.unwrap();
    let sub_err = service
        .remove_inventory_checkout(&sub, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(sub_err.is_code(ErrorCode::InvalidRequest));
    assert!(unmerged_wt.exists());

    // 3. Detached HEAD worktree is rejected
    let detached_wt = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-detached".into(),
            operation_id: "op-detached".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("detached".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap()
    .checkout_root;
    git(&detached_wt, &["checkout", "--detach", "HEAD"])
        .await
        .unwrap();
    let detach_err = service
        .remove_inventory_checkout(&detached_wt, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(detach_err.is_code(ErrorCode::InvalidRequest));
    assert!(detached_wt.exists());

    // 4. Removing one missing worktree cleans only its own metadata and leaves sibling missing intact
    let missing_a = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-ma".into(),
            operation_id: "op-ma".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("missing-a".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    let missing_b = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-mb".into(),
            operation_id: "op-mb".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("missing-b".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    tokio::fs::remove_dir_all(&missing_a.checkout_root)
        .await
        .unwrap();
    tokio::fs::remove_dir_all(&missing_b.checkout_root)
        .await
        .unwrap();

    let removed = service
        .remove_inventory_checkout(&missing_a.checkout_root, None, &no_dirs)
        .await
        .unwrap();
    assert!(removed.removed);
    assert!(!missing_a.git_directory.exists());
    assert!(store
        .worktree_binding("user-1", "sess-ma")
        .await
        .unwrap()
        .is_none());
    // Sibling missing worktree metadata and binding remain untouched
    assert!(missing_b.git_directory.exists());
    assert!(store
        .worktree_binding("user-1", "sess-mb")
        .await
        .unwrap()
        .is_some());
}

#[cfg(unix)]
#[tokio::test]
async fn custom_worktree_root_symlink_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("demo");
    repository(&repo).await;
    let real_target = root.join("real-target");
    tokio::fs::create_dir_all(&real_target).await.unwrap();
    let link_root = root.join("linked-root");
    std::os::unix::fs::symlink(&real_target, &link_root).unwrap();

    let config_store = Arc::new(InMemoryLlmConfigStore::new(Default::default()));
    config_store
        .save_worktree_config(&WorktreeConfig {
            root: Some(link_root.to_string_lossy().into_owned()),
            fetch_before_create: false,
            ask_before_delete: true,
        })
        .unwrap();
    let store = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let service = WorktreeService::new(store, root.join(".talos")).with_config_store(config_store);
    let err = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-sym".into(),
            operation_id: "op-sym".into(),
            directory: Some(repo),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("sym-test".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::PermissionDenied));
}
