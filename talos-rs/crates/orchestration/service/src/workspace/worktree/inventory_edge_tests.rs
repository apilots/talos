use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use talos_config::{ConfigStore, GitConfig, InMemoryLlmConfigStore, WorktreeConfig};
use talos_error::ErrorCode;
use talos_store::SqliteExecutionStore;
use talos_types::{GitPlacement, WorktreeCommand, WorktreeRequest};

use super::inventory_tests::run_worktree;
use super::placement::tests::repository;
use super::{git, WorktreeService};

#[tokio::test]
async fn inventory_remove_handles_acp_native_bindings_locked_and_unbound_missing() {
    use agent_protocol::acp_binding::{provider_id, Binding};
    use agent_protocol::AgentSessionContext;
    use talos_config::EffectiveWorkspace;
    use talos_store::NativeBindingKey;
    use talos_types::{AgentProviderKind, SessionKind};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("demo");
    repository(&repo).await;
    let db_path = root.join("execution.sqlite");
    let store = Arc::new(SqliteExecutionStore::open(&db_path).await.unwrap());
    let db = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(&db_path),
    )
    .await
    .unwrap();
    let service = WorktreeService::new(store.clone(), root.join(".talos"));

    let workspace_root = root.join("workspace-root");
    tokio::fs::create_dir_all(&workspace_root).await.unwrap();
    let no_dirs = HashMap::new();

    let register_acp_session = |session_id: &str, checkout: &Path, fresh: bool| {
        let db = db.clone();
        let store = store.clone();
        let workspace_root = workspace_root.clone();
        let checkout = checkout.to_path_buf();
        let session_id = session_id.to_owned();
        async move {
            let scope = AgentSessionContext {
                session_kind: SessionKind::Standard,
                definition: None,
                provider_kind: AgentProviderKind::Claude,
                bound_agent_id: None,
                session_id: session_id.clone(),
                workspace: EffectiveWorkspace {
                    workspace_id: "ws-1".into(),
                    user_id: "user-1".into(),
                    root: workspace_root,
                },
            };
            sqlx::query(
                "INSERT INTO sessions(session_key,user_id,provider_kind,workspace_id,binding_json)
                 VALUES(?,?,?,?,?)",
            )
            .bind(&session_id)
            .bind("user-1")
            .bind(AgentProviderKind::Claude.as_str())
            .bind("ws-1")
            .bind(serde_json::to_string(&scope).unwrap())
            .execute(&db)
            .await
            .unwrap();
            let mut binding = Binding::new(checkout, format!("native-{session_id}"));
            binding.fresh = fresh;
            let key = NativeBindingKey {
                provider_id: provider_id(AgentProviderKind::Claude).unwrap(),
                provider_kind: AgentProviderKind::Claude,
                workspace_id: "ws-1",
                user_id: "user-1",
                bound_agent_id: None,
                session_id: &session_id,
            };
            store
                .save_native_binding(key, &binding.encode().unwrap())
                .await
                .unwrap();
        }
    };

    // 1. Non-fresh ACP native session attached to checkout blocks removal (existing & missing).
    let wt_attached = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-acp-live".into(),
            operation_id: "op-acp-live".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("acp-live".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    register_acp_session("sess-acp-live", &wt_attached.checkout_root, false).await;
    let err = service
        .remove_inventory_checkout(&wt_attached.checkout_root, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert!(wt_attached.checkout_root.exists());
    // Even if checkout dir goes missing, non-fresh ACP binding still refuses silent unbind.
    tokio::fs::remove_dir_all(&wt_attached.checkout_root)
        .await
        .unwrap();
    let missing_err = service
        .remove_inventory_checkout(&wt_attached.checkout_root, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(missing_err.is_code(ErrorCode::Conflict));
    assert!(wt_attached.git_directory.exists());

    // 2. Fresh ACP native session refuses removal without resolved unbound directory,
    // and restores the exact project directory (not workspace.root) when provided.
    let wt_fresh = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-acp-fresh".into(),
            operation_id: "op-acp-fresh".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("acp-fresh".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    register_acp_session("sess-acp-fresh", &wt_fresh.checkout_root, true).await;
    let missing_dir_err = service
        .remove_inventory_checkout(&wt_fresh.checkout_root, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(missing_dir_err.is_code(ErrorCode::Conflict));
    assert!(wt_fresh.checkout_root.exists());

    let mut fresh_dirs = HashMap::new();
    fresh_dirs.insert("sess-acp-fresh".into(), repo.clone());
    let removed = service
        .remove_inventory_checkout(&wt_fresh.checkout_root, None, &fresh_dirs)
        .await
        .unwrap();
    assert!(removed.removed);
    assert!(!wt_fresh.checkout_root.exists());
    assert!(store
        .worktree_binding("user-1", "sess-acp-fresh")
        .await
        .unwrap()
        .is_none());
    let (_, updated_native, _) = service
        .native_binding("sess-acp-fresh")
        .await
        .unwrap()
        .expect("native binding updated");
    assert_eq!(updated_native.cwd, repo);
    assert_ne!(updated_native.cwd, workspace_root);
    assert_eq!(updated_native.revision, 1);

    // 3. Locked missing worktree metadata is rejected and left intact.
    let wt_locked = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-locked".into(),
            operation_id: "op-locked".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("locked-wt".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    git(
        &repo,
        &[
            "worktree",
            "lock",
            wt_locked.checkout_root.to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    tokio::fs::remove_dir_all(&wt_locked.checkout_root)
        .await
        .unwrap();
    let lock_err = service
        .remove_inventory_checkout(&wt_locked.checkout_root, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(lock_err.is_code(ErrorCode::Conflict));
    assert!(wt_locked.git_directory.exists());

    // 4. Unbound missing worktree is discovered and removed cleanly without touching siblings.
    let wt_keep = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-keep".into(),
            operation_id: "op-keep".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("keep-wt".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    let wt_unbound = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-unbound".into(),
            operation_id: "op-unbound".into(),
            directory: Some(repo.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("unbound-missing".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    store
        .unbind_with_native("user-1", "sess-unbound", None)
        .await
        .unwrap();
    tokio::fs::remove_dir_all(&wt_unbound.checkout_root)
        .await
        .unwrap();
    let removed_unbound = service
        .remove_inventory_checkout(&wt_unbound.checkout_root, None, &no_dirs)
        .await
        .unwrap();
    assert!(removed_unbound.removed);
    assert!(!wt_unbound.git_directory.exists());
    assert!(wt_keep.checkout_root.exists());
    assert!(wt_keep.git_directory.exists());

    // 5. Ambiguous multi-repo missing metadata match is rejected before deleting anything.
    let repo_b = root.join("other-repo");
    repository(&repo_b).await;
    let wt_b = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-other".into(),
            operation_id: "op-other".into(),
            directory: Some(repo_b.clone()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("ambig-wt".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    let wt_b_keep = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-other-keep".into(),
            operation_id: "op-other-keep".into(),
            directory: Some(repo_b),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("other-keep".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    store
        .unbind_with_native("user-1", "sess-other", None)
        .await
        .unwrap();
    tokio::fs::remove_dir_all(&wt_b.checkout_root)
        .await
        .unwrap();
    let dup_meta = wt_keep.git_common_directory.join("worktrees/dup-ambig");
    tokio::fs::create_dir_all(&dup_meta).await.unwrap();
    tokio::fs::write(
        dup_meta.join("gitdir"),
        format!("{}\n", wt_b.checkout_root.join(".git").display()),
    )
    .await
    .unwrap();
    let ambig_err = service
        .remove_inventory_checkout(&wt_b.checkout_root, None, &no_dirs)
        .await
        .unwrap_err();
    assert!(ambig_err.is_code(ErrorCode::Conflict));
    assert!(wt_b.git_directory.exists());
    assert!(dup_meta.exists());
    assert!(wt_b_keep.checkout_root.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn inventory_remove_propagates_permission_errors_without_treating_as_missing() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("demo");
    let healthy_repo = root.join("healthy-repo");
    repository(&repo).await;
    repository(&healthy_repo).await;
    let store = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let service = WorktreeService::new(store.clone(), root.join(".talos"));
    let healthy = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-healthy".into(),
            operation_id: "op-healthy".into(),
            directory: Some(healthy_repo),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("healthy-wt".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();
    let binding = run_worktree(
        &service,
        "user-1",
        WorktreeRequest {
            turn_text: vec![],
            session_id: "sess-perm".into(),
            operation_id: "op-perm".into(),
            directory: Some(repo),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: Some("perm-check".into()),
                    base_ref: None,
                },
            },
        },
    )
    .await
    .unwrap()
    .binding
    .unwrap();

    let parent = binding.checkout_root.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
    let can_stat_as_root = tokio::fs::try_exists(&binding.checkout_root).await.is_ok();
    let list_result = service.list_inventory(&HashMap::new()).await;
    let result = service
        .remove_inventory_checkout(&binding.checkout_root, None, &HashMap::new())
        .await;
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();

    if !can_stat_as_root {
        let listed = list_result.expect("inaccessible repo must not abort inventory listing");
        assert!(listed
            .repos
            .iter()
            .flat_map(|r| &r.items)
            .any(|item| item.checkout == healthy.checkout_root));
        assert!(result.is_err());
        assert!(binding.checkout_root.exists());
        assert!(binding.git_directory.exists());
        assert!(store
            .worktree_binding("user-1", "sess-perm")
            .await
            .unwrap()
            .is_some());
    }
}

#[tokio::test]
async fn retry_creation_pins_original_checkout_root_and_branch_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("demo");
    repository(&repo).await;
    let root_a = root.join("wt-root-a");
    let root_b = root.join("wt-root-b");
    let config_store = Arc::new(InMemoryLlmConfigStore::new(Default::default()));
    config_store
        .save_worktree_config(&WorktreeConfig {
            root: Some(root_a.to_string_lossy().into_owned()),
            fetch_before_create: false,
            ask_before_delete: true,
        })
        .unwrap();
    config_store
        .save_git_config(&GitConfig {
            branch_prefix: "alpha/".into(),
            ..Default::default()
        })
        .unwrap();

    let db_path = root.join("execution.sqlite");
    let store = Arc::new(SqliteExecutionStore::open(&db_path).await.unwrap());
    let db = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(&db_path),
    )
    .await
    .unwrap();
    let service =
        WorktreeService::new(store, root.join(".talos")).with_config_store(config_store.clone());

    sqlx::query(
        "CREATE TRIGGER reject_retry_result BEFORE UPDATE ON worktree_operations
         WHEN NEW.result_json IS NOT NULL BEGIN SELECT RAISE(FAIL, 'interrupted receipt'); END",
    )
    .execute(&db)
    .await
    .unwrap();

    let request = WorktreeRequest {
        turn_text: vec![],
        session_id: "sess-retry-pin".into(),
        operation_id: "op-retry-pin".into(),
        directory: Some(repo.clone()),
        command: WorktreeCommand::Place {
            placement: GitPlacement::CreateWorktree {
                branch_name: Some("retry-pin".into()),
                base_ref: None,
            },
        },
    };
    run_worktree(&service, "user-1", request.clone())
        .await
        .unwrap_err();
    let expected_checkout = root_a.join("demo/retry-pin");
    assert!(expected_checkout.join(".git").is_file());

    // Change BOTH worktree.root and git.branch_prefix before retrying the interrupted operation.
    sqlx::query("DROP TRIGGER reject_retry_result")
        .execute(&db)
        .await
        .unwrap();
    config_store
        .save_worktree_config(&WorktreeConfig {
            root: Some(root_b.to_string_lossy().into_owned()),
            fetch_before_create: false,
            ask_before_delete: true,
        })
        .unwrap();
    config_store
        .save_git_config(&GitConfig {
            branch_prefix: "beta/".into(),
            ..Default::default()
        })
        .unwrap();

    let retried = run_worktree(&service, "user-1", request).await.unwrap();
    let binding = retried.binding.unwrap();
    assert_eq!(binding.checkout_root, expected_checkout);
    let branch = git(&binding.checkout_root, &["branch", "--show-current"])
        .await
        .unwrap();
    assert_eq!(branch.trim(), "alpha/retry-pin");
    assert!(!root_b.exists());
}
