use super::super::worktree::placement::tests::repository;
use super::*;
use futures_util::StreamExt;

struct Fixture {
    _directory: tempfile::TempDir,
    repository: PathBuf,
    home: PathBuf,
    owner: WorkerWorktreeService,
}
impl Fixture {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let repo = root.join("repo");
        repository(&repo).await;
        let store = Arc::new(
            WorkerExecutionStore::open(&root.join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let home = root.join(".talos");
        let owner = WorkerWorktreeService::new(store, home.clone());
        Self {
            _directory: directory,
            repository: repo,
            home,
            owner,
        }
    }
    fn request(&self, session: &str, action: WorktreeCommand) -> WorktreeRequest {
        WorktreeRequest {
            session_id: session.into(),
            operation_id: uuid::Uuid::new_v4().to_string(),
            directory: Some(self.repository.clone()),
            caller: None,
            command: action,
        }
    }
}
async fn execute(
    owner: &WorkerWorktreeService,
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
    panic!("Worker must return a result or an error");
}
fn create() -> WorktreeCommand {
    WorktreeCommand::Place {
        placement: GitPlacement::CreateWorktree { base_ref: None },
    }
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
            .filename(f._directory.path().join("worker.sqlite")),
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
    let reopened = WorkerWorktreeService::new(
        Arc::new(
            WorkerExecutionStore::open(&f._directory.path().join("worker.sqlite"))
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
        definition: None,
        session_id: "first".into(),
        agent_id: "default".into(),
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
            definition: None,
            session_id: "first".into(),
            agent_id: "default".into(),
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

#[tokio::test]
async fn snapshot_and_list_reads_do_not_wait_for_the_mutation_guard() {
    let f = Fixture::new().await;
    let _guard = f.owner.execution_guard().await;
    for command in [WorktreeCommand::Read, WorktreeCommand::List] {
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
async fn snapshots_do_not_revalidate_git_registration_but_open_boundaries_do() {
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
    let _guard = f.owner.execution_guard().await;
    let (snapshot, _) = execute(&f.owner, f.request("first", WorktreeCommand::Read))
        .await
        .unwrap();
    assert_eq!(snapshot.binding, Some(binding.clone()));
    assert_eq!(
        f.owner.current_checkout("alice", "first").await.unwrap(),
        Some(binding.checkout_root)
    );
    assert!(
        execute(&f.owner, f.request("first", WorktreeCommand::Verify))
            .await
            .is_err()
    );
}
