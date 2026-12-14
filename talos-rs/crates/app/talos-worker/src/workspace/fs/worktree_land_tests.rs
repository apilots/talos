use super::super::worktree::placement::tests::repository;
use super::*;
use futures_util::StreamExt;

struct LandFixture {
    _directory: tempfile::TempDir,
    repository: PathBuf,
    owner: WorkerWorktreeService,
}

impl LandFixture {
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
            owner,
        }
    }

    fn request(&self, session: &str, command: WorktreeCommand) -> WorktreeRequest {
        WorktreeRequest {
            session_id: session.into(),
            operation_id: uuid::Uuid::new_v4().to_string(),
            directory: Some(self.repository.clone()),
            caller: None,
            command,
        }
    }

    async fn admit_active_turn(
        &self,
        session_id: &str,
        tree_identity: SessionTreeIdentity,
        working_directory: Option<PathBuf>,
    ) {
        let session = agent_protocol::AgentSessionContext {
            definition: None,
            session_id: session_id.into(),
            agent_id: "default".into(),
            workspace: talos_config::EffectiveWorkspace {
                workspace_id: "default".into(),
                user_id: "alice".into(),
                root: self.repository.clone(),
            },
        };
        let context = agent_protocol::AgentContext {
            tree_identity,
            history_cursor: Default::default(),
            session: session.clone(),
            turn_id: format!("turn-{session_id}"),
            project_id: None,
            working_directory,
            environment: None,
            model: None,
            model_selection: ModelSelection::without_reasoning(ModelRef {
                provider: "anthropic".into(),
                id: "claude".into(),
            }),
            permission_mode: Some(UserPermissionMode::default()),
        };
        let turn_id = format!("turn-{session_id}");
        let identity = AgentTurnRef::new(session_id, &turn_id);
        let command = agent_protocol::AgentExecutionCommand::Run {
            params: Box::new(agent_protocol::AgentRunParams {
                subagent_limit: None,
                command: None,
                automation_origin: None,
                context,
                input: talos_agent_api::AgentMessage {
                    message_id: format!("msg-{session_id}"),
                    turn_id: turn_id.clone(),
                    role: talos_agent_api::AgentMessageRole::User,
                    status: talos_agent_api::AgentMessageStatus::Completed,
                    blocks: vec![],
                    created_at: 1,
                    completed_at: Some(1),
                },
                intent: agent_protocol::AgentRunIntent::Start,
            }),
        };
        let events = vec![talos_agent_api::AgentEvent {
            identity,
            sequence: 1,
            occurred_at: 1,
            payload: talos_agent_api::AgentEventPayload::TurnStarted(
                talos_agent_api::AgentTurnStarted {},
            ),
        }];
        let checkpoint = agent_protocol::AgentRunCheckpoint {
            last_sequence: 1,
            messages: vec![],
            metrics: Default::default(),
        };
        self.owner
            .store
            .admit(&session, &command, events, &checkpoint)
            .await
            .unwrap();
    }

    async fn finish_active_turn(&self, session_id: &str) {
        let session = agent_protocol::AgentSessionContext {
            definition: None,
            session_id: session_id.into(),
            agent_id: "default".into(),
            workspace: talos_config::EffectiveWorkspace {
                workspace_id: "default".into(),
                user_id: "alice".into(),
                root: self.repository.clone(),
            },
        };
        let turn_id = format!("turn-{session_id}");
        let identity = AgentTurnRef::new(session_id, &turn_id);
        let events = vec![talos_agent_api::AgentEvent {
            identity,
            sequence: 2,
            occurred_at: 2,
            payload: talos_agent_api::AgentEventPayload::TurnCompleted(
                talos_agent_api::AgentTurnCompleted {
                    stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                },
            ),
        }];
        let checkpoint = agent_protocol::AgentRunCheckpoint {
            last_sequence: 2,
            messages: vec![],
            metrics: Default::default(),
        };
        self.owner
            .store
            .append(
                &session,
                events,
                &checkpoint,
                Some(agent_protocol::AgentExecutionSettlement::Finished {
                    memory_usage: Vec::new(),
                    metrics: Default::default(),
                }),
            )
            .await
            .unwrap();
    }
}

async fn execute(
    owner: &WorkerWorktreeService,
    request: WorktreeRequest,
) -> TalosResult<WorktreeResult> {
    let mut updates = owner.execute("alice".into(), request);
    while let Some(update) = updates.next().await {
        if let WorktreeUpdate::Completed(result) = update? {
            return Ok(result);
        }
    }
    panic!("Worker must return a result or an error");
}

async fn commit_file(dir: &Path, file: &str, content: &str, message: &str) -> String {
    tokio::fs::write(dir.join(file), content).await.unwrap();
    git(dir, &["add", file]).await.unwrap();
    git(
        dir,
        &[
            "-c",
            "user.name=Worker",
            "-c",
            "user.email=worker@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-m",
            message,
        ],
    )
    .await
    .unwrap();
    git(dir, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .trim()
        .into()
}

fn create_worktree() -> WorktreeCommand {
    WorktreeCommand::Place {
        placement: GitPlacement::CreateWorktree { base_ref: None },
    }
}

#[tokio::test]
async fn prepare_admission_checks_child_binding_before_root_fallback() {
    let f = LandFixture::new().await;
    let root_created = execute(&f.owner, f.request("root", create_worktree()))
        .await
        .unwrap();
    let root_checkout = root_created.binding.unwrap().checkout_root;

    let subagent_context = |session_id: &str| agent_protocol::AgentContext {
        tree_identity: SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("root", "t0"),
            tree_root_session_id: "root".into(),
            path: AgentPath::root().join("worker").unwrap(),
        },
        history_cursor: Default::default(),
        session: agent_protocol::AgentSessionContext {
            definition: None,
            session_id: session_id.into(),
            agent_id: "default".into(),
            workspace: talos_config::EffectiveWorkspace {
                workspace_id: "default".into(),
                user_id: "alice".into(),
                root: f.repository.clone(),
            },
        },
        turn_id: "t1".into(),
        project_id: None,
        working_directory: None,
        environment: None,
        model: None,
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "anthropic".into(),
            id: "claude".into(),
        }),
        permission_mode: Some(UserPermissionMode::default()),
    };

    // Inherit child with no own binding falls back to root binding.
    f.owner
        .prepare_admission(&subagent_context("inherit-child"))
        .await
        .unwrap();

    // Isolated child with own binding uses its own valid binding even if root's .git is removed.
    let child_created = execute(&f.owner, f.request("isolated-child", create_worktree()))
        .await
        .unwrap();
    let child_checkout = child_created.binding.unwrap().checkout_root;
    tokio::fs::rename(root_checkout.join(".git"), root_checkout.join(".git.bak"))
        .await
        .unwrap();
    f.owner
        .prepare_admission(&subagent_context("isolated-child"))
        .await
        .unwrap();
    assert_eq!(
        f.owner
            .current_checkout("alice", "isolated-child")
            .await
            .unwrap(),
        Some(child_checkout)
    );
    // Inherit child falls back to root binding, so breaking root rejects it.
    assert!(f
        .owner
        .prepare_admission(&subagent_context("inherit-child"))
        .await
        .is_err());
}

#[tokio::test]
async fn land_merges_commits_produces_numstat_and_allows_unrelated_active_subagents() {
    let f = LandFixture::new().await;
    let w1_checkout = execute(&f.owner, f.request("worker-1", create_worktree()))
        .await
        .unwrap()
        .binding
        .unwrap()
        .checkout_root;
    let w2_checkout = execute(&f.owner, f.request("worker-2", create_worktree()))
        .await
        .unwrap()
        .binding
        .unwrap()
        .checkout_root;

    let w1_rev = commit_file(&w1_checkout, "alpha.txt", "line1\nline2\n", "Add alpha").await;
    let w2_rev = commit_file(&w2_checkout, "beta.txt", "b1\nb2\nb3\n", "Add beta").await;

    // Coordinator and worker-2 are actively running turns while worker-1 lands.
    f.admit_active_turn(
        "coordinator",
        SessionTreeIdentity::Primary,
        Some(f.repository.clone()),
    )
    .await;
    f.admit_active_turn(
        "worker-2",
        SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("coordinator", "turn-coordinator"),
            tree_root_session_id: "coordinator".into(),
            path: AgentPath::root().join("worker_2").unwrap(),
        },
        Some(w2_checkout.clone()),
    )
    .await;

    let result1 = execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Land {
                checkout: w1_checkout.clone(),
                target_branch_or_rev: Some("main".into()),
            },
        ),
    )
    .await
    .unwrap();
    let land1 = result1.land.expect("land result");
    assert_eq!(land1.source_rev, w1_rev);
    assert_eq!(land1.files_changed, 1);
    assert_eq!(land1.insertions, 2);
    assert_eq!(land1.deletions, 0);
    assert_eq!(
        tokio::fs::read_to_string(f.repository.join("alpha.txt"))
            .await
            .unwrap(),
        "line1\nline2\n"
    );

    // Landing worker-1 while worker-1 itself is active is rejected.
    f.admit_active_turn(
        "worker-1",
        SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("coordinator", "turn-coordinator"),
            tree_root_session_id: "coordinator".into(),
            path: AgentPath::root().join("worker_1").unwrap(),
        },
        Some(w1_checkout.clone()),
    )
    .await;
    assert!(execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Land {
                checkout: w1_checkout.clone(),
                target_branch_or_rev: None,
            },
        ),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::ActiveTurnRunning));

    // Finish worker-1 and remove its worktree via land-before-remove while worker-2 is still active.
    f.finish_active_turn("worker-1").await;
    assert_ne!(w2_rev, w1_rev);

    // Remove worker-1 (landed) succeeds while worker-2 is still active and cleans up binding.
    execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Remove {
                checkout: w1_checkout.clone(),
                delete_branch: true,
                target_rev: Some(land1.target_rev),
                force_discard: false,
            },
        ),
    )
    .await
    .unwrap();
    assert!(!w1_checkout.exists());
    assert_eq!(
        f.owner
            .store
            .worktree_binding("alice", "worker-1")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn land_rejects_dirty_target_and_dirty_member_preserving_edits() {
    let f = LandFixture::new().await;
    let w_checkout = execute(&f.owner, f.request("worker", create_worktree()))
        .await
        .unwrap()
        .binding
        .unwrap()
        .checkout_root;
    commit_file(&w_checkout, "feature.txt", "from worker\n", "Worker commit").await;

    // Dirty target checkout is rejected with Conflict and user edits are preserved.
    tokio::fs::write(f.repository.join("source"), "user-uncommitted-edit")
        .await
        .unwrap();
    let err = execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Land {
                checkout: w_checkout.clone(),
                target_branch_or_rev: None,
            },
        ),
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert_eq!(
        tokio::fs::read_to_string(f.repository.join("source"))
            .await
            .unwrap(),
        "user-uncommitted-edit"
    );
    assert!(!f.repository.join("feature.txt").exists());

    // Restore target checkout, then dirty member worktree.
    git(&f.repository, &["restore", "--", "source"])
        .await
        .unwrap();
    tokio::fs::write(w_checkout.join("untracked.txt"), "wip")
        .await
        .unwrap();
    let err = execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Land {
                checkout: w_checkout.clone(),
                target_branch_or_rev: None,
            },
        ),
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert_eq!(
        tokio::fs::read_to_string(w_checkout.join("untracked.txt"))
            .await
            .unwrap(),
        "wip"
    );
    assert!(!f.repository.join("feature.txt").exists());
}

#[tokio::test]
async fn remove_enforces_land_before_remove_and_supports_force_discard_and_binding_cleanup() {
    let f = LandFixture::new().await;
    let w_checkout = execute(&f.owner, f.request("worker", create_worktree()))
        .await
        .unwrap()
        .binding
        .unwrap()
        .checkout_root;
    let branch = git(&w_checkout, &["branch", "--show-current"])
        .await
        .unwrap()
        .trim()
        .to_owned();
    commit_file(&w_checkout, "unlanded.txt", "pending\n", "Unlanded commit").await;
    let main_rev = git(&f.repository, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .trim()
        .to_owned();

    // Unlanded commit blocks Remove when target_rev is given and force_discard is false.
    let err = execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Remove {
                checkout: w_checkout.clone(),
                delete_branch: true,
                target_rev: Some(main_rev.clone()),
                force_discard: false,
            },
        ),
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert!(w_checkout.exists());
    assert!(f
        .owner
        .store
        .worktree_binding("alice", "worker")
        .await
        .unwrap()
        .is_some());

    // Dirty file also blocks Remove when target_rev is given and force_discard is false.
    tokio::fs::write(w_checkout.join("dirty.txt"), "unsaved")
        .await
        .unwrap();
    let err = execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Remove {
                checkout: w_checkout.clone(),
                delete_branch: false,
                target_rev: Some(main_rev.clone()),
                force_discard: false,
            },
        ),
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert!(w_checkout.exists());

    // force_discard = true overrides both dirty files and unlanded commits and releases binding.
    execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Remove {
                checkout: w_checkout.clone(),
                delete_branch: true,
                target_rev: Some(main_rev),
                force_discard: true,
            },
        ),
    )
    .await
    .unwrap();
    assert!(!w_checkout.exists());
    assert_eq!(
        f.owner
            .store
            .worktree_binding("alice", "worker")
            .await
            .unwrap(),
        None
    );
    assert!(git(
        &f.repository,
        &["show-ref", "--verify", &format!("refs/heads/{branch}")],
    )
    .await
    .is_err());
}

#[test]
fn worktree_serde_remains_backward_compatible_with_legacy_json() {
    let legacy_remove = serde_json::json!({
        "action": "remove",
        "checkout": "/tmp/wt",
        "deleteBranch": true
    });
    let cmd: WorktreeCommand = serde_json::from_value(legacy_remove).unwrap();
    assert_eq!(
        cmd,
        WorktreeCommand::Remove {
            checkout: PathBuf::from("/tmp/wt"),
            delete_branch: true,
            target_rev: None,
            force_discard: false,
        }
    );

    let legacy_result = serde_json::json!({
        "binding": null,
        "worktrees": []
    });
    let res: WorktreeResult = serde_json::from_value(legacy_result).unwrap();
    assert_eq!(
        res,
        WorktreeResult {
            binding: None,
            worktrees: vec![],
            land: None,
        }
    );
}

#[tokio::test]
async fn land_aborts_merge_conflict_and_leaves_target_checkout_clean() {
    let f = LandFixture::new().await;
    let w1_checkout = execute(&f.owner, f.request("worker-1", create_worktree()))
        .await
        .unwrap()
        .binding
        .unwrap()
        .checkout_root;
    let w2_checkout = execute(&f.owner, f.request("worker-2", create_worktree()))
        .await
        .unwrap()
        .binding
        .unwrap()
        .checkout_root;

    commit_file(&w1_checkout, "source", "from-worker-1\n", "Worker 1 edit").await;
    commit_file(&w2_checkout, "source", "from-worker-2\n", "Worker 2 edit").await;

    execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Land {
                checkout: w1_checkout,
                target_branch_or_rev: None,
            },
        ),
    )
    .await
    .unwrap();

    let err = execute(
        &f.owner,
        f.request(
            "coordinator",
            WorktreeCommand::Land {
                checkout: w2_checkout,
                target_branch_or_rev: None,
            },
        ),
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert_eq!(
        tokio::fs::read_to_string(f.repository.join("source"))
            .await
            .unwrap(),
        "from-worker-1\n"
    );
    assert!(git(&f.repository, &["status", "--porcelain"])
        .await
        .unwrap()
        .trim()
        .is_empty());
}
