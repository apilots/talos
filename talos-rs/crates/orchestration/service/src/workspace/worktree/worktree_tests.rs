use super::*;
use crate::turns::history::tests::{admit_turn, scope};
use talos_tools::{ToolDispatchOutcome, ToolRegistry};
use talos_types::AgentProviderKind;

async fn call(
    registry: &ToolRegistry,
    root: &std::path::Path,
    id: &str,
    name: &str,
    args: serde_json::Value,
) -> serde_json::Value {
    let invocation = registry.build_function_invocation(id, name, args).unwrap();
    let context = registry
        .build_context("session-1", "alice", None)
        .with_turn_id("turn-0")
        .with_provider_kind(AgentProviderKind::Kernel)
        .with_bound_agent_id("agent-1")
        .with_project_root(root);
    let ToolDispatchOutcome::Executed { payload } = registry
        .execute_invocation_with_context(invocation, context)
        .await
        .unwrap()
    else {
        panic!("The built-in worktree tool should execute in its trusted invocation.");
    };
    payload.structured_content().unwrap().clone()
}

#[tokio::test]
async fn deferred_tool_discovers_the_runtime_and_binds_without_a_product_callback() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let repository = root.join("repo");
    std::fs::create_dir(&repository).unwrap();
    for args in [
        vec!["init", "--initial-branch=main", "--template="],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Initial",
        ],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&repository)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let store = Arc::new(
        talos_store::SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    admit_turn(&store, &scope(), 0, 10, false).await;
    let service = Arc::new(WorktreeService::new(store, root.join(".talos")));
    let registry = ToolRegistry::new();
    talos_tools::register_core_local_tools(&registry);
    registry.set_worktree_control(Arc::new(WorktreeToolControl(service.clone())));

    let result = call(
        &registry,
        &repository,
        "search",
        "ToolSearch",
        serde_json::json!({"query":"worktree"}),
    )
    .await;
    assert_eq!(result["activated_tools"], serde_json::json!(["worktree"]));
    let created = call(
        &registry,
        &repository,
        "create",
        "worktree",
        serde_json::json!({"action":"create"}),
    )
    .await;
    let binding: talos_types::SessionWorktreeBinding =
        serde_json::from_value(created["binding"].clone()).unwrap();
    assert_eq!(
        service
            .current_checkout("alice", "session-1")
            .await
            .unwrap(),
        Some(talos_tools::CheckoutSnapshot {
            path: binding.checkout_root.clone(),
            verified: true
        })
    );
    let replay = call(
        &registry,
        &binding.checkout_root,
        "create",
        "worktree",
        serde_json::json!({"action":"create"}),
    )
    .await;
    assert_eq!(replay, created);
    let list = call(
        &registry,
        &binding.checkout_root,
        "list",
        "worktree",
        serde_json::json!({"action":"list"}),
    )
    .await;
    assert!(list["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["sessionId"] == "session-1"));
    let moved = root.join("renamed");
    assert!(std::process::Command::new("git")
        .current_dir(&repository)
        .args(["worktree", "move"])
        .arg(&binding.checkout_root)
        .arg(&moved)
        .status()
        .unwrap()
        .success());
    let mut config = talos_config::Config::default();
    crate::test_support::config::configure_model(&mut config);
    let mut context = crate::test_support::config::run_params(&config, scope(), "repair").context;
    context.working_directory = Some(binding.checkout_root.clone());
    for case in ["missing", "ordinary-directory", "other-repository"] {
        match case {
            "ordinary-directory" => std::fs::create_dir(&binding.checkout_root).unwrap(),
            "other-repository" => assert!(std::process::Command::new("git")
                .current_dir(&binding.checkout_root)
                .args(["init", "--template="])
                .status()
                .unwrap()
                .success()),
            _ => {}
        }
        service
            .prepare_admission(&context, AgentProviderKind::Kernel)
            .await
            .unwrap();
        assert!(service
            .prepare_admission(&context, AgentProviderKind::Codex)
            .await
            .is_err());
        assert_eq!(
            service
                .current_checkout("alice", "session-1")
                .await
                .unwrap(),
            Some(talos_tools::CheckoutSnapshot {
                path: binding.checkout_root.clone(),
                verified: false
            }),
            "{case}"
        );
        let stale = call(
            &registry,
            &binding.checkout_root,
            case,
            "worktree",
            serde_json::json!({"action":"list"}),
        )
        .await;
        assert_eq!(stale["unavailable"], true, "{case}");
    }
    call(
        &registry,
        &binding.checkout_root,
        "repair",
        "worktree",
        serde_json::json!({"action":"bind", "checkout": moved}),
    )
    .await;
    assert!(service
        .prepare_admission(&context, AgentProviderKind::Codex)
        .await
        .is_err());
    context.working_directory = Some(moved.clone());
    service
        .prepare_admission(&context, AgentProviderKind::Codex)
        .await
        .unwrap();
    assert_eq!(
        service
            .current_checkout("alice", "session-1")
            .await
            .unwrap(),
        Some(talos_tools::CheckoutSnapshot {
            path: moved,
            verified: true
        })
    );
}

#[tokio::test]
async fn injected_directory_change_check_gates_bind_and_unbind_without_acp() {
    use futures_util::StreamExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use talos_types::{GitPlacement, WorktreeCommand};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    let wt = root.join("wt");
    std::fs::create_dir(&repo).unwrap();
    for args in [
        vec!["init", "--initial-branch=main", "--template="],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Initial",
        ],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    assert!(std::process::Command::new("git")
        .current_dir(&repo)
        .args(["worktree", "add", "--detach"])
        .arg(&wt)
        .status()
        .unwrap()
        .success());

    let store = Arc::new(
        talos_store::SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    admit_turn(&store, &scope(), 0, 10, true).await;

    let checks = Arc::new(AtomicUsize::new(0));
    let checks_ref = checks.clone();
    let pinned = wt.clone();
    let service = WorktreeService::new(store, root.join(".talos")).with_directory_change_check(
        Arc::new(move |_session, target| {
            checks_ref.fetch_add(1, Ordering::SeqCst);
            let pinned = pinned.clone();
            Box::pin(async move {
                if target.as_deref() != Some(pinned.as_path()) {
                    return Err(talos_error::TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "directory change rejected by injected policy",
                    ));
                }
                Ok(())
            })
        }),
    );

    let run = |command| {
        let mut stream = service.execute(
            "alice".into(),
            WorktreeRequest {
                session_id: "session-1".into(),
                operation_id: uuid::Uuid::new_v4().to_string(),
                directory: Some(repo.clone()),
                command,
                caller: None,
                turn_text: Vec::new(),
            },
        );
        async move {
            let mut last = None;
            while let Some(item) = stream.next().await {
                last = Some(item);
            }
            last.unwrap()
        }
    };

    // Read-only list does not trigger directory change check.
    assert!(run(WorktreeCommand::List).await.is_ok());
    assert_eq!(checks.load(Ordering::SeqCst), 0);

    // Binding the permitted checkout passes through the check.
    assert!(run(WorktreeCommand::Place {
        placement: GitPlacement::BindWorktree {
            checkout: wt.clone()
        }
    })
    .await
    .is_ok());
    assert_eq!(checks.load(Ordering::SeqCst), 1);

    // Unbind is rejected by the injected check.
    assert!(run(WorktreeCommand::Unbind)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(checks.load(Ordering::SeqCst), 2);
}

#[cfg(not(any(feature = "acp-provisioning", feature = "acp-antigravity")))]
#[tokio::test]
async fn default_build_allows_kernel_and_fails_closed_for_external_provider_worktree_and_directory_changes(
) {
    use crate::computer::host::tests::UnusedFiles;
    use crate::computer::{ExecutionManagement, ExecutionRuntime, SessionResources};
    use crate::test_support::service_fixture::{
        configured_test_config, init_git_worktrees, request_source, service_from_caps,
        start_turn_request,
    };
    use crate::{Actor, TalosService};
    use futures_util::StreamExt;
    use talos_storage::SqliteStorage;
    use talos_store::session::SessionStore;
    use talos_types::{
        GitPlacement, GitWorktreeRequest, OptionalCurrentDirectoryPatch, SessionPatch,
        WorktreeCommand,
    };

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let (repo, mut wts) = init_git_worktrees(&root, &["wt-1", "wt-2"]);
    let (wt1, wt2) = (wts.remove(0), wts.remove(0));

    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.clone()));
    config.apply_derived_paths();
    let (actor, peer_id) = (Actor::regular("alice"), uuid::Uuid::new_v4().to_string());

    let rt = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();
    let host = rt
        .start(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap();
    let storage = Arc::new(
        SqliteStorage::new(config.talos_paths().sqlite_db.to_str().unwrap())
            .await
            .unwrap(),
    );
    let (service, sessions) = service_from_caps(
        storage.clone(),
        &config,
        rt.execution_capabilities(&host, &peer_id).unwrap(),
    )
    .await;
    service.set_session_owner(host.session_owner());

    let sel = talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
        provider: "anthropic".into(),
        id: "test-model".into(),
    });
    for (id, kind) in [
        ("kernel-s", AgentProviderKind::Kernel),
        ("codex-s", AgentProviderKind::Codex),
    ] {
        let mut rec = crate::test_support::test_session_record(id);
        (
            rec.user_id,
            rec.provider_kind,
            rec.conf.model_selection,
            rec.current_directory,
        ) = ("alice".into(), kind, Some(sel.clone()), Some(repo.clone()));
        sessions.insert_session_record(&rec).await.unwrap();
    }
    let dir_patch = |p: Option<&std::path::Path>| SessionPatch {
        current_directory: Some(p.map_or(OptionalCurrentDirectoryPatch::Clear, |x| {
            OptionalCurrentDirectoryPatch::Set { path: x.to_owned() }
        })),
        ..Default::default()
    };

    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "kernel-s".into(),
                checkout: wt1.clone(),
            },
        )
        .await
        .unwrap();
    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "kernel-s".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        service
            .patch_session(&actor, "kernel-s", dir_patch(Some(&wt1)))
            .await
            .unwrap()
            .current_directory
            .as_ref(),
        Some(&wt1)
    );
    assert_eq!(
        service
            .patch_session(&actor, "kernel-s", dir_patch(None))
            .await
            .unwrap()
            .current_directory,
        None
    );

    let mut codex_scope = scope();
    (
        codex_scope.session_id,
        codex_scope.provider_kind,
        codex_scope.bound_agent_id,
    ) = ("codex-s".into(), AgentProviderKind::Codex, None);
    admit_turn(&rt.execution_store(), &codex_scope, 0, 10, true).await;

    let assert_codex_fail_closed = |svc: TalosService, wt_svc: Arc<WorktreeService>| {
        let (actor, repo, wt1, wt2, sessions, storage, home) = (
            actor.clone(),
            repo.clone(),
            wt1.clone(),
            wt2.clone(),
            sessions.clone(),
            storage.clone(),
            home.clone(),
        );
        async move {
            let before_rec = sessions
                .get_session_record("codex-s")
                .await
                .unwrap()
                .unwrap();
            let count = |t: &str| {
                let p = storage.pool().clone();
                let q = format!("SELECT COUNT(*) FROM {t} WHERE session_id = 'codex-s'");
                async move {
                    sqlx::query_scalar::<_, i64>(&q)
                        .fetch_one(&p)
                        .await
                        .unwrap()
                }
            };
            let (before_ops, before_b) = (
                count("worktree_operations").await,
                count("worktree_bindings").await,
            );
            for req in [
                GitWorktreeRequest::Rebind {
                    session_id: "codex-s".into(),
                    checkout: wt1,
                },
                GitWorktreeRequest::Unbind {
                    session_id: "codex-s".into(),
                },
            ] {
                assert!(svc
                    .manage_git_worktree(&actor, req)
                    .await
                    .unwrap_err()
                    .is_code(talos_error::ErrorCode::ServiceUnavailable));
            }
            let mut direct = wt_svc.execute(
                "alice".into(),
                WorktreeRequest {
                    session_id: "codex-s".into(),
                    operation_id: uuid::Uuid::new_v4().to_string(),
                    directory: Some(repo.clone()),
                    command: WorktreeCommand::Place {
                        placement: GitPlacement::CreateWorktree {
                            branch_name: Some("fail-closed".into()),
                            base_ref: None,
                        },
                    },
                    caller: None,
                    turn_text: Vec::new(),
                },
            );
            assert!(direct
                .next()
                .await
                .unwrap()
                .unwrap_err()
                .is_code(talos_error::ErrorCode::ServiceUnavailable));
            for patch in [dir_patch(Some(&wt2)), dir_patch(None)] {
                assert!(svc
                    .patch_session(&actor, "codex-s", patch)
                    .await
                    .unwrap_err()
                    .is_code(talos_error::ErrorCode::ServiceUnavailable));
            }
            svc.patch_session(&actor, "codex-s", dir_patch(Some(&repo)))
                .await
                .unwrap();
            assert_eq!(
                sessions
                    .get_session_record("codex-s")
                    .await
                    .unwrap()
                    .unwrap(),
                before_rec
            );
            assert_eq!(
                (
                    count("worktree_operations").await,
                    count("worktree_bindings").await
                ),
                (before_ops, before_b)
            );
            assert!(!home.join("worktrees").exists());
        }
    };

    assert_codex_fail_closed(service.clone(), rt.worktrees.clone()).await;
    let mut codex_turn = start_turn_request("codex-s", "create worktree");
    codex_turn.provider_kind = Some(AgentProviderKind::Codex);
    codex_turn.git_placement = Some(GitPlacement::CreateWorktree {
        branch_name: Some("codex-wt".into()),
        base_ref: None,
    });
    assert!(service
        .start_turn(&actor, request_source(), codex_turn, None)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(!home.join("worktrees").exists());

    host.shutdown().await.unwrap();
    rt.shutdown().await.unwrap();
    drop((service, host, rt));

    let mgmt = ExecutionManagement::open(&config, peer_id)
        .await
        .unwrap()
        .unwrap();
    let (mgmt_svc, _) =
        service_from_caps(storage.clone(), &config, mgmt.execution_capabilities()).await;
    assert_eq!(
        mgmt_svc
            .patch_session(&actor, "kernel-s", dir_patch(Some(&repo)))
            .await
            .unwrap()
            .current_directory
            .as_ref(),
        Some(&repo)
    );
    mgmt_svc
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "kernel-s".into(),
                checkout: wt2.clone(),
            },
        )
        .await
        .unwrap();
    mgmt_svc
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "kernel-s".into(),
            },
        )
        .await
        .unwrap();
    assert_codex_fail_closed(mgmt_svc, mgmt.worktrees).await;
}
