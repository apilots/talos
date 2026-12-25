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
        configured_test_config, request_source, start_turn_request,
    };
    use crate::{Actor, TalosService, TimelineEventService};
    use futures_util::StreamExt;
    use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
    use talos_error::TalosResult;
    use talos_storage::SqliteStorage;
    use talos_store::node::{NodeStore, SqliteNodeStore};
    use talos_store::project::SqliteProjectStore;
    use talos_store::session::{SessionStore, SqliteSessionStore};
    use talos_types::{
        GitPlacement, GitWorktreeRequest, OptionalCurrentDirectoryPatch, SessionPatch,
        WorktreeCommand,
    };

    struct TestAuth;
    #[async_trait::async_trait]
    impl AuthService for TestAuth {
        async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
            Ok(())
        }
        async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
            Ok(RequestIdentity {
                user_id: token.to_string(),
                username: None,
                role: talos_auth::UserRole::User,
                user_type: Default::default(),
                auth_disabled: false,
                access_token: Some(token.to_string()),
            })
        }
    }
    #[async_trait::async_trait]
    impl UserService for TestAuth {
        async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
            Ok(UserDto {
                user_id: actor.user_id.clone(),
                username: actor.user_id.clone(),
                email: None,
                role: actor.role,
                r#type: talos_auth::UserType::Free,
                disabled: false,
                created_at: 0,
                updated_at: 0,
            })
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let repo = root.join("repo");
    let wt1 = root.join("wt-1");
    let wt2 = root.join("wt-2");
    std::fs::create_dir_all(&repo).unwrap();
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
    for wt in [&wt1, &wt2] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(["worktree", "add", "--detach"])
            .arg(wt)
            .status()
            .unwrap()
            .success());
    }

    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.clone()));
    config.apply_derived_paths();
    let actor = Actor::regular("alice");
    let peer_id = uuid::Uuid::new_v4().to_string();

    let build_service = |storage: Arc<SqliteStorage>,
                         cfg: talos_config::Config,
                         caps: crate::ExecutionCapabilities| async move {
        let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
        let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
        let nodes = Arc::new(SqliteNodeStore::new(&storage));
        nodes
            .upsert_local(talos_types::NodeStatus::Enabled, 1)
            .await
            .unwrap();
        let auth = Arc::new(TestAuth);
        let events = Arc::new(TimelineEventService::new(sessions.clone()));
        let service = TalosService::with_execution_capabilities(
            crate::NodeAccess::local(nodes, Default::default()),
            sessions.clone(),
            projects,
            events,
            cfg,
            auth.clone(),
            auth,
            caps,
        );
        (service, sessions)
    };

    // 1. Live ExecutionRuntime::build
    let runtime = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();
    let host = runtime
        .start(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap();
    let storage = Arc::new(
        SqliteStorage::new(config.talos_paths().sqlite_db.to_str().unwrap())
            .await
            .unwrap(),
    );
    let (service, sessions) = build_service(
        storage.clone(),
        config.clone(),
        runtime.execution_capabilities(&host, &peer_id).unwrap(),
    )
    .await;
    service.set_session_owner(host.session_owner());

    let selection = talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
        provider: "anthropic".into(),
        id: "test-model".into(),
    });
    let mut kernel = crate::test_support::test_session_record("kernel-s");
    kernel.user_id = "alice".into();
    kernel.provider_kind = AgentProviderKind::Kernel;
    kernel.conf.model_selection = Some(selection.clone());
    kernel.current_directory = Some(repo.clone());
    sessions.insert_session_record(&kernel).await.unwrap();

    let mut codex = crate::test_support::test_session_record("codex-s");
    codex.user_id = "alice".into();
    codex.provider_kind = AgentProviderKind::Codex;
    codex.conf.model_selection = Some(selection);
    codex.current_directory = Some(repo.clone());
    sessions.insert_session_record(&codex).await.unwrap();

    // Kernel operations succeed in live mode.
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
    let patched = service
        .patch_session(
            &actor,
            "kernel-s",
            SessionPatch {
                current_directory: Some(OptionalCurrentDirectoryPatch::Set { path: wt1.clone() }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(patched.current_directory.as_ref(), Some(&wt1));
    let cleared = service
        .patch_session(
            &actor,
            "kernel-s",
            SessionPatch {
                current_directory: Some(OptionalCurrentDirectoryPatch::Clear),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cleared.current_directory, None);

    // Seed an admitted scope for codex-s as well so direct WorktreeService calls see Codex scope.
    let mut codex_scope = scope();
    codex_scope.session_id = "codex-s".into();
    codex_scope.provider_kind = AgentProviderKind::Codex;
    codex_scope.bound_agent_id = None;
    admit_turn(&runtime.execution_store(), &codex_scope, 0, 10, true).await;

    let assert_codex_fail_closed = |svc: TalosService, wt_svc: Arc<WorktreeService>| {
        let actor = actor.clone();
        let repo = repo.clone();
        let wt1 = wt1.clone();
        let wt2 = wt2.clone();
        let sessions = sessions.clone();
        let storage = storage.clone();
        let home = home.clone();
        async move {
            let before_record = sessions
                .get_session_record("codex-s")
                .await
                .unwrap()
                .unwrap();
            let before_ops: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM worktree_operations WHERE session_id = 'codex-s'",
            )
            .fetch_one(storage.pool())
            .await
            .unwrap();
            let before_bindings: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM worktree_bindings WHERE session_id = 'codex-s'",
            )
            .fetch_one(storage.pool())
            .await
            .unwrap();

            assert!(svc
                .manage_git_worktree(
                    &actor,
                    GitWorktreeRequest::Rebind {
                        session_id: "codex-s".into(),
                        checkout: wt1.clone(),
                    },
                )
                .await
                .unwrap_err()
                .is_code(talos_error::ErrorCode::ServiceUnavailable));
            assert!(svc
                .manage_git_worktree(
                    &actor,
                    GitWorktreeRequest::Unbind {
                        session_id: "codex-s".into(),
                    },
                )
                .await
                .unwrap_err()
                .is_code(talos_error::ErrorCode::ServiceUnavailable));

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
            let direct_err = direct.next().await.unwrap().unwrap_err();
            assert!(direct_err.is_code(talos_error::ErrorCode::ServiceUnavailable));

            assert!(svc
                .patch_session(
                    &actor,
                    "codex-s",
                    SessionPatch {
                        current_directory: Some(OptionalCurrentDirectoryPatch::Set {
                            path: wt2.clone(),
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err()
                .is_code(talos_error::ErrorCode::ServiceUnavailable));
            assert!(svc
                .patch_session(
                    &actor,
                    "codex-s",
                    SessionPatch {
                        current_directory: Some(OptionalCurrentDirectoryPatch::Clear),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err()
                .is_code(talos_error::ErrorCode::ServiceUnavailable));

            // No-op / same-directory and pin-only patches on Codex remain allowed.
            svc.patch_session(
                &actor,
                "codex-s",
                SessionPatch {
                    current_directory: Some(OptionalCurrentDirectoryPatch::Set {
                        path: repo.clone(),
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            assert_eq!(
                sessions
                    .get_session_record("codex-s")
                    .await
                    .unwrap()
                    .unwrap(),
                before_record
            );
            assert_eq!(
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM worktree_operations WHERE session_id = 'codex-s'",
                )
                .fetch_one(storage.pool())
                .await
                .unwrap(),
                before_ops
            );
            assert_eq!(
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM worktree_bindings WHERE session_id = 'codex-s'",
                )
                .fetch_one(storage.pool())
                .await
                .unwrap(),
                before_bindings
            );
            assert!(!home.join("worktrees").exists());
        }
    };

    assert_codex_fail_closed(service.clone(), runtime.worktrees.clone()).await;

    // Also verify StartTurnRequest.git_placement fails closed for Codex in live mode.
    let mut codex_turn = start_turn_request("codex-s", "create worktree");
    codex_turn.provider_kind = Some(AgentProviderKind::Codex);
    codex_turn.git_placement = Some(GitPlacement::CreateWorktree {
        branch_name: Some("codex-wt".into()),
        base_ref: None,
    });
    let turn_err = service
        .start_turn(&actor, request_source(), codex_turn, None)
        .await
        .unwrap_err();
    assert!(
        turn_err.is_code(talos_error::ErrorCode::ServiceUnavailable),
        "unexpected codex_turn err: {turn_err:?}"
    );
    assert!(!home.join("worktrees").exists());

    host.shutdown().await.unwrap();
    runtime.shutdown().await.unwrap();
    drop(service);
    drop(host);
    drop(runtime);

    // 2. Management ExecutionManagement::open
    let mgmt = ExecutionManagement::open(&config, peer_id.clone())
        .await
        .unwrap()
        .unwrap();
    let (mgmt_service, _) = build_service(
        storage.clone(),
        config.clone(),
        mgmt.execution_capabilities(),
    )
    .await;
    let mgmt_patched = mgmt_service
        .patch_session(
            &actor,
            "kernel-s",
            SessionPatch {
                current_directory: Some(OptionalCurrentDirectoryPatch::Set { path: repo.clone() }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(mgmt_patched.current_directory.as_ref(), Some(&repo));
    mgmt_service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "kernel-s".into(),
                checkout: wt2.clone(),
            },
        )
        .await
        .unwrap();
    mgmt_service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "kernel-s".into(),
            },
        )
        .await
        .unwrap();
    assert_codex_fail_closed(mgmt_service.clone(), mgmt.worktrees.clone()).await;
}
