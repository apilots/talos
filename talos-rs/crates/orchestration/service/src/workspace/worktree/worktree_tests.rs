use super::*;
use crate::turns::history::tests::{admit_turn, scope};
use talos_tools::{ToolDispatchOutcome, ToolRegistry};
use talos_types::{AgentProviderKind, WorktreeRequest};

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
        panic!("ToolSearch must remain available.");
    };
    payload.structured_content().unwrap().clone()
}

#[tokio::test]
async fn worktree_service_replays_placement_without_exposing_a_kernel_tool() {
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
    admit_turn(&store, &scope(), 0, 10, true).await;
    let service = Arc::new(WorktreeService::new(store, root.join(".talos")));
    let registry = ToolRegistry::new();
    talos_tools::register_core_local_tools(&registry);
    registry.set_worktree_control(service.clone());

    let result = call(
        &registry,
        &repository,
        "search",
        "ToolSearch",
        serde_json::json!({"query":"worktree"}),
    )
    .await;
    assert!(!result["activated_tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|tool| tool == "worktree"));
    use talos_types::{GitPlacement, WorktreeCommand};
    let run = |id: &str, command| {
        let req = WorktreeRequest {
            session_id: "session-1".into(),
            operation_id: id.to_string(),
            directory: Some(repository.clone()),
            command,
            caller: None,
            turn_text: vec![],
        };
        let svc = service.clone();
        async move {
            let (tx, _rx) = tokio::sync::mpsc::channel(4);
            svc.run("alice", req, &tx).await.unwrap()
        }
    };
    let create = WorktreeCommand::Place {
        placement: GitPlacement::CreateWorktree {
            branch_name: Some("feature".into()),
            base_ref: None,
        },
    };
    let binding = run("create", create.clone()).await.binding.unwrap();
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
    assert_eq!(run("create", create).await.binding.as_ref(), Some(&binding));
    assert!(run("list", WorktreeCommand::List)
        .await
        .worktrees
        .iter()
        .any(|entry| entry.session_id.as_deref() == Some("session-1")));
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
        assert!(run(case, WorktreeCommand::List).await.unavailable);
    }
    run(
        "repair",
        WorktreeCommand::Place {
            placement: GitPlacement::BindWorktree {
                checkout: moved.clone(),
            },
        },
    )
    .await;
    assert!(service
        .prepare_admission(&context, AgentProviderKind::Codex)
        .await
        .is_err());
    assert!(service
        .prepare_admission(&context, AgentProviderKind::Kernel)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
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
