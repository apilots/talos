use super::*;
use crate::workspace::worktree::placement::tests::repository;
use futures_util::StreamExt;

struct Fixture {
    _directory: tempfile::TempDir,
    repository: PathBuf,
    home: PathBuf,
    owner: WorktreeService,
}
impl Fixture {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let repo = root.join("repo");
        repository(&repo).await;
        let store = Arc::new(
            SqliteExecutionStore::open(&root.join("execution.sqlite"))
                .await
                .unwrap(),
        );
        let home = root.join(".talos");
        let owner = WorktreeService::new(store, home.clone());
        Self {
            _directory: directory,
            repository: repo,
            home,
            owner,
        }
    }
    fn request(&self, session: &str, action: WorktreeCommand) -> WorktreeRequest {
        WorktreeRequest {
            turn_text: vec![],
            session_id: session.into(),
            operation_id: uuid::Uuid::new_v4().to_string(),
            directory: Some(self.repository.clone()),
            caller: None,
            command: action,
        }
    }
}
async fn execute(
    owner: &WorktreeService,
    request: WorktreeRequest,
) -> TalosResult<(WorktreeResult, Vec<GitPlacementNotice>)> {
    let mut updates = owner.execute("alice".into(), request);
    let mut notices = Vec::new();
    while let Some(update) = updates.next().await {
        match update? {
            WorktreeUpdate::Notice(notice) => notices.push(notice),
            WorktreeUpdate::Completed(result) => return Ok((result, notices)),
        }
    }
    panic!("Worktree must return a result or an error");
}
fn create() -> WorktreeCommand {
    named(None)
}

fn named(branch_name: Option<&str>) -> WorktreeCommand {
    WorktreeCommand::Place {
        placement: GitPlacement::CreateWorktree {
            branch_name: branch_name.map(str::to_owned),
            base_ref: None,
        },
    }
}

#[tokio::test]
async fn linked_source_uses_main_project_and_skips_branch_and_directory_conflicts() {
    let f = Fixture::new().await;
    let parent = f.home.join("worktrees/repo");
    let (first, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    assert_eq!(
        first.binding.unwrap().checkout_root,
        parent.join("worktree")
    );
    git(&f.repository, &["branch", "talos/fix-login"])
        .await
        .unwrap();
    tokio::fs::create_dir(parent.join("fix-login-2"))
        .await
        .unwrap();
    let request = f.request("first", named(Some("fix-login")));
    let (result, _) = execute(&f.owner, request.clone()).await.unwrap();
    let checkout = result.binding.unwrap().checkout_root;
    assert_eq!(checkout, parent.join("fix-login-3"));
    assert_eq!(
        git(&checkout, &["branch", "--show-current"])
            .await
            .unwrap()
            .trim(),
        "talos/fix-login-3"
    );
    assert!(parent
        .join("fix-login-2")
        .read_dir()
        .unwrap()
        .next()
        .is_none());
    let mut changed = request;
    changed.command = named(Some("other"));
    assert!(execute(&f.owner, changed)
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
}

#[tokio::test]
async fn creation_retries_the_recorded_suffix_after_a_failed_receipt() {
    let f = Fixture::new().await;
    let parent = f.home.join("worktrees/repo");
    tokio::fs::create_dir_all(parent.join("worktree"))
        .await
        .unwrap();
    let db = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(f._directory.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER reject_creation BEFORE UPDATE ON worktree_operations WHEN NEW.result_json IS NOT NULL BEGIN SELECT RAISE(FAIL, 'unavailable receipt'); END").execute(&db).await.unwrap();
    let request = f.request("first", create());
    execute(&f.owner, request.clone()).await.unwrap_err();
    assert!(parent.join("worktree-2/.git").is_file());
    tokio::fs::remove_dir(parent.join("worktree"))
        .await
        .unwrap();
    sqlx::query("DROP TRIGGER reject_creation")
        .execute(&db)
        .await
        .unwrap();
    let (result, _) = execute(&f.owner, request).await.unwrap();
    assert_eq!(
        result.binding.unwrap().checkout_root,
        parent.join("worktree-2")
    );
    assert!(!parent.join("worktree").exists());
}

#[tokio::test]
async fn rejects_invalid_branch_names_before_creating_directories() {
    let f = Fixture::new().await;
    for name in [
        "",
        "../escape",
        "/tmp/task",
        "a\\b",
        "a--b",
        "-a",
        "a-",
        "a_b",
        "A",
        "任务",
    ] {
        let error = execute(&f.owner, f.request("first", named(Some(name))))
            .await
            .unwrap_err();
        assert!(error.is_code(ErrorCode::InvalidRequest), "{name}");
    }
    assert!(!f.home.join("worktrees").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn managed_parents_never_follow_links_and_dangling_leaf_is_taken() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new().await;
    let root = f.home.join("worktrees");
    let project = root.join("repo");
    let outside = f.home.join("outside");
    tokio::fs::create_dir_all(&outside).await.unwrap();
    for path in [&root, &project] {
        symlink(&outside, path).unwrap();
        execute(&f.owner, f.request("first", create()))
            .await
            .unwrap_err();
        assert!(outside.read_dir().unwrap().next().is_none());
        tokio::fs::remove_file(path).await.unwrap();
        tokio::fs::create_dir(path).await.unwrap();
    }
    symlink(outside.join("missing"), project.join("worktree")).unwrap();
    let (result, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    assert_eq!(
        result.binding.unwrap().checkout_root,
        project.join("worktree-2")
    );
    assert!(!outside.join("missing").exists());
}

#[tokio::test]
async fn operation_identity_cannot_move_to_another_repository() {
    let f = Fixture::new().await;
    let mut request = f.request(
        "first",
        WorktreeCommand::Place {
            placement: GitPlacement::CreateBranch {
                name: "feature/first".into(),
                base_ref: None,
            },
        },
    );
    execute(&f.owner, request.clone()).await.unwrap();
    let other = f._directory.path().join("other");
    repository(&other).await;
    request.directory = Some(other.clone());
    assert!(execute(&f.owner, request)
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    assert_eq!(
        git(&other, &["branch", "--show-current"])
            .await
            .unwrap()
            .trim(),
        "main"
    );
}

#[tokio::test]
async fn removal_recovers_after_git_succeeds_before_the_receipt_commits() {
    let f = Fixture::new().await;
    let (created, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    let checkout = created.binding.unwrap().checkout_root;
    let replacement = f.request("first", create());
    execute(&f.owner, replacement).await.unwrap();
    let db = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(f._directory.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER reject_worktree_result BEFORE UPDATE ON worktree_operations WHEN NEW.result_json IS NOT NULL BEGIN SELECT RAISE(FAIL, 'unavailable receipt'); END")
        .execute(&db).await.unwrap();
    let mut request = f.request(
        "other",
        WorktreeCommand::Remove {
            checkout: checkout.clone(),
            delete_branch: false,
        },
    );
    request.directory = Some(checkout.clone());
    execute(&f.owner, request.clone()).await.unwrap_err();
    assert!(!checkout.exists());
    sqlx::query("DROP TRIGGER reject_worktree_result")
        .execute(&db)
        .await
        .unwrap();
    execute(&f.owner, request.clone()).await.unwrap();
    execute(&f.owner, request).await.unwrap();
}

#[tokio::test]
async fn creation_persists_binding_and_replays_the_same_checkout_after_restart() {
    let f = Fixture::new().await;
    let request = f.request("first", create());
    let (first, notices) = execute(&f.owner, request.clone()).await.unwrap();
    assert!(matches!(
        notices.as_slice(),
        [
            GitPlacementNotice {
                status: GitPlacementStatus::Started,
                ..
            },
            GitPlacementNotice {
                status: GitPlacementStatus::Succeeded { .. },
                ..
            },
        ]
    ));
    let binding = first.binding.as_ref().unwrap();
    assert!(binding.checkout_root.starts_with(f.home.join("worktrees")));
    let reopened = WorktreeService::new(
        Arc::new(
            SqliteExecutionStore::open(&f._directory.path().join("execution.sqlite"))
                .await
                .unwrap(),
        ),
        f.home,
    );
    let (retry, _) = execute(&reopened, request).await.unwrap();
    assert_eq!(first, retry);
    assert_eq!(
        reopened
            .store
            .worktree_owner(&binding.checkout_root.to_string_lossy())
            .await
            .unwrap(),
        Some("first".into())
    );
}

#[tokio::test]
async fn competing_sessions_cannot_bind_an_idle_sessions_checkout_and_retirement_releases_it() {
    let f = Fixture::new().await;
    let (first, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    let checkout = first.binding.unwrap().checkout_root;
    let bind = || WorktreeCommand::Place {
        placement: GitPlacement::BindWorktree {
            checkout: checkout.clone(),
        },
    };
    let conflict = execute(&f.owner, f.request("second", bind()))
        .await
        .unwrap_err();
    assert!(conflict.is_code(ErrorCode::Conflict));
    execute(&f.owner, f.request("first", bind())).await.unwrap();
    let scope = agent_protocol::AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        definition: None,
        session_id: "first".into(),
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "default".into(),
            user_id: "alice".into(),
            root: f.repository.clone(),
        },
    };
    f.owner.store.retire(&scope).await.unwrap();
    let (second, third) = tokio::join!(
        execute(&f.owner, f.request("second", bind())),
        execute(&f.owner, f.request("third", bind())),
    );
    assert_eq!(
        [second.is_ok(), third.is_ok()]
            .into_iter()
            .filter(|ok| *ok)
            .count(),
        1
    );
    assert!(second
        .err()
        .or_else(|| third.err())
        .unwrap()
        .is_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn removal_checks_occupancy_and_dirty_state_and_preserves_the_branch() {
    let f = Fixture::new().await;
    let (first, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    let checkout = first.binding.unwrap().checkout_root;
    let branch = git(&checkout, &["branch", "--show-current"]).await.unwrap();
    let remove = || WorktreeCommand::Remove {
        checkout: checkout.clone(),
        delete_branch: false,
    };
    assert!(execute(&f.owner, f.request("other", remove()))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    f.owner
        .store
        .retire(&agent_protocol::AgentSessionContext {
            session_kind: talos_types::SessionKind::Standard,
            definition: None,
            session_id: "first".into(),
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: None,
            workspace: talos_config::EffectiveWorkspace {
                workspace_id: "default".into(),
                user_id: "alice".into(),
                root: f.repository.clone(),
            },
        })
        .await
        .unwrap();
    tokio::fs::write(checkout.join("source"), "dirty")
        .await
        .unwrap();
    assert!(execute(&f.owner, f.request("other", remove()))
        .await
        .is_err());
    assert!(checkout.exists());
    git(&checkout, &["restore", "--", "source"]).await.unwrap();
    execute(&f.owner, f.request("other", remove()))
        .await
        .unwrap();
    assert!(!checkout.exists());
    git(
        &f.repository,
        &[
            "show-ref",
            "--verify",
            &format!("refs/heads/{}", branch.trim()),
        ],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn checkout_notices_do_not_claim_to_create_a_branch() {
    let f = Fixture::new().await;
    git(&f.repository, &["branch", "existing"]).await.unwrap();
    let (_, notices) = execute(
        &f.owner,
        f.request(
            "first",
            WorktreeCommand::Place {
                placement: GitPlacement::CheckoutBranch {
                    name: "existing".into(),
                },
            },
        ),
    )
    .await
    .unwrap();
    assert!(notices
        .iter()
        .all(|notice| notice.action != GitPlacementAction::Branch));
}

#[cfg(unix)]
#[tokio::test]
async fn list_resolves_aliases_for_ownership_but_rejects_checkout_subdirectories() {
    let f = Fixture::new().await;
    let (created, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    let binding = created.binding.unwrap();
    let alias = f.home.join("alias");
    tokio::fs::symlink(&binding.checkout_root, &alias)
        .await
        .unwrap();
    tokio::fs::create_dir(alias.join("nested")).await.unwrap();
    // Git versions differ in whether they resolve aliases before emitting porcelain.
    let output = format!(
        "worktree {0}/nested\0\0worktree {0}\0branch refs/heads/topic\0\0",
        alias.display()
    );
    let entries = f
        .owner
        .list_entries(&binding.git_common_directory, &output)
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].checkout, binding.checkout_root);
    assert_eq!(entries[0].session_id.as_deref(), Some("first"));
    assert_eq!(entries[0].branch.as_deref(), Some("refs/heads/topic"));
}

#[tokio::test]
async fn snapshot_and_list_reads_do_not_wait_for_the_mutation_guard() {
    let f = Fixture::new().await;
    let _guard = f.owner.execution_guard().await.unwrap();
    for command in [
        WorktreeCommand::Read,
        WorktreeCommand::Verify,
        WorktreeCommand::List,
    ] {
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            execute(&f.owner, f.request("first", command)),
        )
        .await
        .expect("reads must not wait for another Session's mutation")
        .unwrap();
    }
}

#[tokio::test]
async fn temporary_loss_of_registration_preserves_the_snapshot_and_recovers_without_rebinding() {
    let f = Fixture::new().await;
    let (created, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    let binding = created.binding.unwrap();
    tokio::fs::rename(
        binding.checkout_root.join(".git"),
        binding.checkout_root.join("saved-git"),
    )
    .await
    .unwrap();
    let _guard = f.owner.execution_guard().await.unwrap();
    let (snapshot, _) = execute(&f.owner, f.request("first", WorktreeCommand::Read))
        .await
        .unwrap();
    assert_eq!(snapshot.binding, Some(binding.clone()));
    assert!(snapshot.unavailable);
    let root = binding.checkout_root;
    assert_eq!(
        f.owner.current_checkout("alice", "first").await.unwrap(),
        Some(talos_tools::CheckoutSnapshot {
            path: root.clone(),
            verified: false
        })
    );
    assert!(
        execute(&f.owner, f.request("first", WorktreeCommand::Verify))
            .await
            .is_err()
    );
    tokio::fs::rename(root.join("saved-git"), root.join(".git"))
        .await
        .unwrap();
    assert!(
        !execute(&f.owner, f.request("first", WorktreeCommand::Read))
            .await
            .unwrap()
            .0
            .unavailable
    );
}

#[tokio::test]
async fn current_checkout_inherits_the_missing_root_path_before_first_turn() {
    let f = Fixture::new().await;
    assert_eq!(
        f.owner.current_checkout("alice", "first").await.unwrap(),
        None
    );
    let (created, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    let checkout = created.binding.unwrap().checkout_root;
    tokio::fs::rename(&checkout, f.home.join("moved"))
        .await
        .unwrap();
    let root = agent_protocol::AgentSessionContext::from_saved_ids(
        talos_types::SessionKind::Standard,
        talos_types::AgentProviderKind::Kernel,
        None,
        "first".into(),
        "workspace".into(),
        "alice".into(),
    );
    let child = agent_protocol::ChildSession {
        subagent: SubagentRef {
            session_id: "child".into(),
            path: "/root/child".parse().unwrap(),
            parent: talos_agent_api::AgentTurnRef::new(&root.session_id, "turn"),
        },
        provider_kind: root.provider_kind,
        bound_agent_id: root.bound_agent_id.clone(),
        model_selection: None,
        last_activity: 1,
        created_at: 1,
    };
    f.owner
        .store
        .import_subagents(&root, None, vec![child], false)
        .await
        .unwrap();
    for session in ["first", "child"] {
        assert_eq!(
            f.owner.current_checkout("alice", session).await.unwrap(),
            Some(talos_tools::CheckoutSnapshot {
                path: checkout.clone(),
                verified: false
            })
        );
    }
    assert!(f.owner.current_checkout("bob", "child").await.is_err());
}

#[tokio::test]
async fn list_preserves_unavailable_binding_when_the_repository_is_missing() {
    let f = Fixture::new().await;
    let (created, _) = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap();
    tokio::fs::rename(&f.repository, f.home.join("moved-repo"))
        .await
        .unwrap();
    let mut request = f.request("first", WorktreeCommand::List);
    request.directory = None;
    let (listed, _) = execute(&f.owner, request).await.unwrap();
    assert!(listed.unavailable);
    assert_eq!(listed.binding, created.binding);
    assert!(listed.worktrees.is_empty());
}

#[tokio::test]
async fn removed_after_merge_can_unbind_without_a_source_directory() {
    let f = Fixture::new().await;
    let root = execute(&f.owner, f.request("first", create()))
        .await
        .unwrap()
        .0
        .binding
        .unwrap()
        .checkout_root;
    let branch = git(&root, &["branch", "--show-current"]).await.unwrap();
    git(&f.repository, &["merge", "--ff-only", branch.trim()])
        .await
        .unwrap();
    git(
        &f.repository,
        &["worktree", "remove", root.to_str().unwrap()],
    )
    .await
    .unwrap();
    let mut request = f.request("first", WorktreeCommand::Read);
    request.directory = None;
    assert!(
        execute(&f.owner, request.clone())
            .await
            .unwrap()
            .0
            .unavailable
    );
    request.command = WorktreeCommand::List;
    let (listed, notices) = execute(&f.owner, request.clone()).await.unwrap();
    assert!(listed.unavailable);
    assert_eq!(listed.binding.unwrap().checkout_root, root);
    assert!(listed.worktrees.is_empty());
    assert!(notices.is_empty());
    request.command = WorktreeCommand::Unbind;
    assert!(f
        .owner
        .execute("bob".into(), request.clone())
        .next()
        .await
        .unwrap()
        .is_err());
    assert_eq!(
        f.owner.current_checkout("alice", "first").await.unwrap(),
        Some(talos_tools::CheckoutSnapshot {
            path: root.clone(),
            verified: false
        })
    );
    let result = execute(&f.owner, request).await.unwrap().0;
    assert!(!result.unavailable && result.binding.is_none());
    assert!(f
        .owner
        .current_checkout("alice", "first")
        .await
        .unwrap()
        .is_none());
    assert!(f
        .owner
        .store
        .worktree_owner(root.to_str().unwrap())
        .await
        .unwrap()
        .is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn peer_cannot_claim_checkout_between_removal_check_and_git_remove() {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    const PEER_ROOT: &str = "TALOS_TEST_WORKTREE_REMOVAL_ROOT";
    if let Some(root) = std::env::var_os(PEER_ROOT).map(PathBuf::from) {
        let store = SqliteExecutionStore::open_current(&root.join("execution.sqlite"))
            .await
            .unwrap();
        let owner = WorktreeService::new(Arc::new(store), root.join(".talos"));
        execute(
            &owner,
            WorktreeRequest {
                turn_text: vec![],
                session_id: "remover".into(),
                operation_id: "remove".into(),
                directory: Some(root.join("repo")),
                caller: None,
                command: WorktreeCommand::Remove {
                    checkout: root.join("checkout"),
                    delete_branch: false,
                },
            },
        )
        .await
        .unwrap();
        return;
    }

    let f = Fixture::new().await;
    let root = f.repository.parent().unwrap();
    let checkout = root.join("checkout");
    git(
        &f.repository,
        &["worktree", "add", "--detach", checkout.to_str().unwrap()],
    )
    .await
    .unwrap();
    // Stop only the other process's final Git command, after Talos checked ownership.
    let shim = root.join("git");
    std::fs::write(
        &shim,
        r#"#!/bin/sh
case " $* " in *" worktree remove "*)
    touch "$TALOS_TEST_WORKTREE_REMOVAL_ROOT/checked"
    remaining=500
    while [ ! -f "$TALOS_TEST_WORKTREE_REMOVAL_ROOT/release" ]; do
        [ "$remaining" -gt 0 ] || exit 1
        sleep 0.02
        remaining=$((remaining - 1))
    done ;;
esac
PATH="$ORIGINAL_GIT_PATH" exec git "$@"
"#,
    )
    .unwrap();
    std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let mut remover = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(PEER_ROOT, root)
        .env("ORIGINAL_GIT_PATH", &path)
        .env(
            "PATH",
            std::env::join_paths(
                std::iter::once(root.to_owned()).chain(std::env::split_paths(&path)),
            )
            .unwrap(),
        )
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !root.join("checked").exists() {
            assert!(
                remover.try_wait().unwrap().is_none(),
                "peer exited before Git remove"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let bind = execute(
        &f.owner,
        f.request(
            "adopter",
            WorktreeCommand::Place {
                placement: GitPlacement::BindWorktree {
                    checkout: checkout.clone(),
                },
            },
        ),
    );
    tokio::pin!(bind);
    // Give the contender an opportunity to finish inside the old check/use gap.
    let early = tokio::time::timeout(Duration::from_secs(1), &mut bind).await;
    std::fs::write(root.join("release"), b"").unwrap();
    assert!(remover.wait().await.unwrap().success());
    let result = match early {
        Ok(result) => result,
        Err(_) => bind.await,
    };
    assert!(!checkout.exists());
    assert!(result
        .expect_err("a peer successfully claimed the checkout that Git removed")
        .is_code(ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn nested_project_keeps_its_directory_and_protects_the_linked_checkout() {
    use crate::turns::history::tests::scope;
    use talos_agent_api::{AgentEvent, AgentEventPayload, AgentTurnStarted};

    let f = Fixture::new().await;
    let root = f.home.join("linked");
    git(
        &f.repository,
        &["worktree", "add", "--detach", root.to_str().unwrap()],
    )
    .await
    .unwrap();
    let nested = root.join("project");
    tokio::fs::create_dir(&nested).await.unwrap();
    let mut config = talos_config::Config::default();
    crate::test_support::config::configure_model(&mut config);
    let mut params = crate::test_support::config::run_params(&config, scope(), "message");
    params.context.project_id = Some("project".into());
    params.context.working_directory = Some(nested.clone());
    f.owner
        .prepare_admission(&params.context, AgentProviderKind::Kernel)
        .await
        .unwrap();
    assert_eq!(
        f.owner
            .current_checkout("alice", "session-1")
            .await
            .unwrap(),
        None
    );
    let mut peer = params.context.clone();
    peer.session.session_id = "peer".into();
    peer.working_directory = Some(root.clone());
    let event = AgentEvent {
        identity: params.context.identity(),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    f.owner
        .store
        .admit(
            &scope(),
            &agent_protocol::AgentExecutionCommand::Run {
                params: Box::new(params),
            },
            vec![event],
            &agent_protocol::AgentRunCheckpoint {
                last_sequence: 1,
                messages: vec![],
                metrics: Default::default(),
            },
        )
        .await
        .unwrap();
    assert!(f
        .owner
        .prepare_admission(&peer, AgentProviderKind::Kernel)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let remove = f.request(
        "peer",
        WorktreeCommand::Remove {
            checkout: root,
            delete_branch: false,
        },
    );
    assert!(execute(&f.owner, remove)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(nested.is_dir());
}

#[tokio::test]
async fn nested_project_allows_concurrent_nested_sessions_in_same_linked_checkout() {
    use crate::turns::history::tests::scope;
    use talos_agent_api::{AgentEvent, AgentEventPayload, AgentTurnStarted};

    let f = Fixture::new().await;
    let root = f.home.join("linked");
    git(
        &f.repository,
        &["worktree", "add", "--detach", root.to_str().unwrap()],
    )
    .await
    .unwrap();
    let nested_a = root.join("workspace-a");
    let nested_b = root.join("workspace-b");
    tokio::fs::create_dir(&nested_a).await.unwrap();
    tokio::fs::create_dir(&nested_b).await.unwrap();
    let mut config = talos_config::Config::default();
    crate::test_support::config::configure_model(&mut config);
    let mut params = crate::test_support::config::run_params(&config, scope(), "message");
    params.context.project_id = Some("project".into());
    params.context.working_directory = Some(nested_a.clone());
    f.owner
        .prepare_admission(&params.context, AgentProviderKind::Kernel)
        .await
        .unwrap();
    let event = AgentEvent {
        identity: params.context.identity(),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    f.owner
        .store
        .admit(
            &scope(),
            &agent_protocol::AgentExecutionCommand::Run {
                params: Box::new(params),
            },
            vec![event],
            &agent_protocol::AgentRunCheckpoint {
                last_sequence: 1,
                messages: vec![],
                metrics: Default::default(),
            },
        )
        .await
        .unwrap();

    let mut second = crate::test_support::config::run_params(&config, scope(), "message-2");
    second.context.session.session_id = "session-2".into();
    second.context.working_directory = Some(nested_b);
    f.owner
        .prepare_admission(&second.context, AgentProviderKind::Kernel)
        .await
        .expect("a second nested session in a linked checkout must not conflict");
}
