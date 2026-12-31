use super::git_placement_tests::{git, initialize_repository};
use crate::test_support::service_fixture::*;
use std::path::PathBuf;
use talos_types::{
    ExternalPermissionResponse, GitWorktreeRemovalState as State, GitWorktreeRequest as Request,
    GitWorktreeResponse, UserActionResponse,
};

const SID: &str = "owner-session";

struct Fixture {
    _temp: tempfile::TempDir,
    repo: PathBuf,
    checkout: PathBuf,
    service: TalosService,
    owner: Actor,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let checkout = root.join("linked");
        initialize_repository(&repo);
        git(&repo, &["worktree", "add", checkout.to_str().unwrap()]);
        let service = Self::open(&root).await;
        let owner = Actor::regular("owner");
        service
            .create_session(
                &owner,
                create_session_params(SID, request_source(), Some(repo.clone())),
            )
            .await
            .unwrap();
        Self {
            _temp: temp,
            repo,
            checkout,
            service,
            owner,
        }
    }
    async fn open(root: &std::path::Path) -> TalosService {
        let config = configured_test_config()
            .with_runtime_paths(talos_config::TalosPaths::from_home(root.join("home")));
        let storage = Arc::new(
            SqliteStorage::new(root.join("session.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        test_application_with_storage(
            TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
            config,
            None,
            storage,
        )
        .await
        .0
    }
    fn remove(&self, reference: &str) -> Request {
        Request::Remove {
            session_id: SID.into(),
            checkout: self.checkout.clone(),
            merged_into: reference.into(),
        }
    }
    async fn run(&self, request: Request) -> TalosResult<GitWorktreeResponse> {
        self.service.manage_git_worktree(&self.owner, request).await
    }
    async fn status(&self) -> GitWorktreeResponse {
        self.run(Request::Status {
            session_id: SID.into(),
        })
        .await
        .unwrap()
    }
    async fn propose(&self) -> String {
        let approval = self
            .service
            .manage_system_worktree("server", self.remove("refs/heads/main"))
            .await
            .unwrap()
            .removal
            .unwrap();
        assert_eq!(approval.state, State::PendingApproval);
        assert_eq!(approval.checkout, self.checkout);
        assert_eq!(
            approval.branch,
            git(&self.checkout, &["branch", "--show-current"]).trim()
        );
        assert_eq!(
            approval.merge_commit,
            git(&self.repo, &["rev-parse", "refs/heads/main"]).trim()
        );
        assert_eq!(
            approval.head,
            git(&self.checkout, &["rev-parse", "HEAD"]).trim()
        );
        approval.operation_id
    }
}

fn decide(id: &str, yes: bool) -> Request {
    Request::RespondRemoval {
        session_id: SID.into(),
        operation_id: id.into(),
        response: UserActionResponse::ExternalPermission(if yes {
            ExternalPermissionResponse::SelectedOption {
                option_id: "remove".into(),
            }
        } else {
            ExternalPermissionResponse::Cancelled
        }),
    }
}

#[tokio::test]
async fn worktree_create_resolves_unique_branches_and_preserves_dirty_checkouts() {
    let f = Fixture::new().await;
    let create = |name: Option<&str>, base: Option<&str>| Request::Create {
        session_id: SID.into(),
        branch_name: name.map(String::from),
        base_ref: base.map(String::from),
    };
    std::fs::write(f.repo.join("plan.md"), "dirty").unwrap();
    let first = f
        .service
        .manage_system_worktree("server", create(Some("fix-test"), Some("main")))
        .await
        .unwrap()
        .checkout
        .unwrap();
    assert_eq!(
        git(&first, &["branch", "--show-current"]).trim(),
        "talos/fix-test"
    );
    assert_eq!(
        std::fs::read_to_string(first.join("plan.md")).unwrap(),
        "# Main checkout"
    );
    std::fs::write(first.join("saved.txt"), "keep").unwrap();
    git(&f.repo, &["update-ref", "refs/remotes/main", "HEAD"]);
    for request in [
        create(None, Some("main")),
        create(None, Some("missing")),
        create(Some("../bad"), None),
    ] {
        assert!(f.run(request).await.is_err());
        assert_eq!(f.status().await.checkout.as_ref(), Some(&first));
    }
    let second = f
        .run(create(None, Some("refs/heads/main")))
        .await
        .unwrap()
        .checkout
        .unwrap();
    assert_ne!(second, first);
    assert!(first.join("saved.txt").is_file());
    assert_eq!(
        std::fs::read_to_string(f.repo.join("plan.md")).unwrap(),
        "dirty"
    );
    assert!(f
        .run(Request::Remove {
            session_id: SID.into(),
            checkout: second,
            merged_into: "refs/heads/main".into()
        })
        .await
        .is_err());
}

#[tokio::test]
async fn worktree_replacement_after_external_removal_requires_the_original_repository() {
    let f = Fixture::new().await;
    f.run(Request::Rebind {
        session_id: SID.into(),
        checkout: f.checkout.clone(),
    })
    .await
    .unwrap();
    git(
        &f.repo,
        &["worktree", "remove", f.checkout.to_str().unwrap()],
    );
    assert!(f.status().await.unavailable);
    let request = Request::Create {
        session_id: SID.into(),
        branch_name: None,
        base_ref: Some("main".into()),
    };
    let original = f.repo.with_file_name("original");
    std::fs::rename(&f.repo, &original).unwrap();
    let other = f.repo.with_file_name("other");
    initialize_repository(&other);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&other, &f.repo).unwrap();
    assert!(f.run(request.clone()).await.is_err());
    assert_eq!(f.status().await.checkout.as_ref(), Some(&f.checkout));
    #[cfg(unix)]
    std::fs::remove_file(&f.repo).unwrap();
    std::fs::rename(original, &f.repo).unwrap();
    let checkout = f.run(request).await.unwrap().checkout.unwrap();
    assert_ne!(checkout, f.checkout);
    assert!(checkout.join("plan.md").exists());
}

#[tokio::test]
async fn worktree_removal_requires_an_exact_owner_decision_and_preserves_the_branch() {
    let f = Fixture::new().await;
    let id = f.propose().await;
    assert_eq!(f.propose().await, id);
    f.service.recover_worktree_removals().await.unwrap();
    assert!(f
        .service
        .manage_system_worktree("server", decide(&id, true))
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(f
        .service
        .manage_git_worktree(&Actor::regular("other"), decide(&id, true))
        .await
        .is_err());
    assert!(f.run(decide("forged", true)).await.is_err());
    assert_eq!(
        f.run(decide(&id, false))
            .await
            .unwrap()
            .removal
            .unwrap()
            .state,
        State::Cancelled
    );
    assert!(f.run(decide(&id, true)).await.is_err());
    assert!(f.checkout.is_dir());
    let next = f.propose().await;
    assert_ne!(id, next);
    assert_eq!(
        f.run(decide(&next, true))
            .await
            .unwrap()
            .removal
            .unwrap()
            .state,
        State::Removed
    );
    assert!(!f.checkout.exists());
    git(&f.repo, &["show-ref", "--verify", "refs/heads/linked"]);
    assert!(f.run(decide(&next, true)).await.is_err());
}

#[tokio::test]
async fn worktree_removal_fails_closed_on_dirty_unmerged_or_changed_targets() {
    let f = Fixture::new().await;
    for invalid in [
        "main",
        "refs/heads/linked",
        "refs/heads/no-such-ref",
        "refs/heads/main~1",
    ] {
        assert!(f.run(f.remove(invalid)).await.is_err());
    }
    let id = f.propose().await;
    std::fs::create_dir_all(f.repo.join(".git/info")).unwrap();
    std::fs::write(f.repo.join(".git/info/exclude"), "local.tmp\n").unwrap();
    std::fs::write(f.checkout.join("local.tmp"), "ignored").unwrap();
    assert!(f.run(decide(&id, true)).await.is_err());
    assert_eq!(f.status().await.removal.unwrap().state, State::Failed);
    assert!(f.checkout.join("local.tmp").exists());
    std::fs::remove_file(f.checkout.join("local.tmp")).unwrap();
    let id = f.propose().await;
    git(&f.repo, &["commit", "--allow-empty", "-m", "move main"]);
    assert!(f.run(decide(&id, true)).await.is_err());
    let id = f.propose().await;
    git(&f.checkout, &["switch", "-c", "new-name"]);
    assert!(f.run(decide(&id, true)).await.is_err());
    let id = f.propose().await;
    git(&f.checkout, &["commit", "--allow-empty", "-m", "unmerged"]);
    assert!(f.run(decide(&id, true)).await.is_err());
    assert!(f.run(f.remove("refs/heads/main")).await.is_err());
    git(&f.checkout, &["switch", "--detach", "main"]);
    assert!(f.run(f.remove("refs/heads/main")).await.is_err());
    assert!(f.checkout.is_dir());
}

#[tokio::test]
async fn worktree_removal_resumes_once_after_busy_approval_and_restart() {
    let mut f = Fixture::new().await;
    let turn = talos_agent_api::AgentTurnRef::new(SID, "busy");
    let busy = crate::test_support::reserve_new_turn_ingress(&f.service, &turn).unwrap();
    let id = f.propose().await;
    let reply = f.run(decide(&id, true)).await.unwrap().removal.unwrap();
    assert_eq!(reply.state, State::Approved);
    f.service.recover_worktree_removals().await.unwrap();
    assert!(f.checkout.exists());
    drop(busy);
    drop(f.service);
    f.service = Fixture::open(f.repo.parent().unwrap()).await;
    let (first, second) = tokio::join!(
        f.service.recover_worktree_removals(),
        f.service.recover_worktree_removals()
    );
    first.unwrap();
    second.unwrap();
    assert_eq!(f.status().await.removal.unwrap().state, State::Removed);
    assert!(!f.checkout.exists());
    git(
        &f.repo,
        &["worktree", "add", f.checkout.to_str().unwrap(), "linked"],
    );
    f.service.recover_worktree_removals().await.unwrap();
    assert!(f.checkout.exists());
}

#[tokio::test]
async fn worktree_removal_approval_after_turn_release_is_immediate_and_expiry_is_final() {
    let f = Fixture::new().await;
    let turn = talos_agent_api::AgentTurnRef::new(SID, "busy");
    let busy = crate::test_support::reserve_new_turn_ingress(&f.service, &turn).unwrap();
    let id = f.propose().await;
    drop(busy);
    let store = f.service.sessions.execution_store.as_ref().unwrap();
    sqlx::query("UPDATE worktree_operations SET removal_json=json_set(removal_json,'$.approval.expiresAt',0) WHERE operation_id=?")
        .bind(&id).execute(talos_store::test_fixtures::pool(store)).await.unwrap();
    assert!(f.run(decide(&id, true)).await.is_err());
    assert_eq!(f.status().await.removal.unwrap().state, State::Expired);
    assert!(f.checkout.exists());
    let busy = crate::test_support::reserve_new_turn_ingress(&f.service, &turn).unwrap();
    let next = f.propose().await;
    drop(busy);
    f.service.recover_worktree_removals().await.unwrap();
    assert!(f.checkout.exists());
    f.run(decide(&next, true)).await.unwrap();
    assert!(!f.checkout.exists());
}

#[tokio::test]
async fn worktree_removal_cannot_resume_after_the_source_disappears() {
    let f = Fixture::new().await;
    let id = f.propose().await;
    let original = f.repo.with_file_name("original");
    std::fs::rename(&f.repo, &original).unwrap();
    assert!(f.run(decide(&id, true)).await.is_err());
    std::fs::rename(&original, &f.repo).unwrap();
    f.service.recover_worktree_removals().await.unwrap();
    assert_eq!(f.status().await.removal.unwrap().state, State::Failed);
    assert!(f.checkout.is_dir());
    assert_ne!(f.propose().await, id);
}

#[tokio::test]
async fn worktree_removal_waits_for_another_session_owner_to_release_its_lease() {
    use talos_error::SessionOwnerKind;
    use talos_run_control::SessionOwner;

    let f = Fixture::new().await;
    let id = f.propose().await;
    let locks = tempfile::tempdir().unwrap();
    let peer = SessionOwner::new(locks.path(), SessionOwnerKind::Tui);
    f.service
        .set_session_owner(SessionOwner::new(locks.path(), SessionOwnerKind::Desktop));
    let lease = peer.pin(SID).unwrap();
    let response = f.run(decide(&id, true)).await.unwrap();
    assert_eq!(response.removal.unwrap().state, State::Approved);
    f.service.recover_worktree_removals().await.unwrap();
    assert!(f.checkout.exists());
    drop(lease);
    f.service.recover_worktree_removals().await.unwrap();
    assert_eq!(f.status().await.removal.unwrap().state, State::Removed);
    assert!(!f.checkout.exists());
}

#[tokio::test]
async fn worktree_deferred_switch_is_deduplicated_and_consumed_after_settlement() {
    use talos_agent_api::{
        AgentEvent, AgentEventPayload, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
    };
    use talos_types::{WorktreeSwitch, WorktreeSwitchState};
    for (index, stop) in [
        AgentStopReason::EndTurn,
        AgentStopReason::OutputLimit,
        AgentStopReason::EndTurn,
        AgentStopReason::EndTurn,
        AgentStopReason::EndTurn,
    ]
    .into_iter()
    .enumerate()
    {
        let f = Fixture::new().await;
        let resume = index == 2;
        let unbind = index >= 3;
        let change = if unbind {
            f.run(Request::Rebind {
                session_id: SID.into(),
                checkout: f.checkout.clone(),
            })
            .await
            .unwrap();
            WorktreeSwitch::Unbind
        } else {
            WorktreeSwitch::Bind {
                checkout: f.checkout.clone(),
            }
        };
        let request = |key: &str, resume: bool| Request::Defer {
            session_id: SID.into(),
            client_request_id: key.into(),
            continue_task: resume,
            change: change.clone(),
        };
        assert!(f.run(request("a", resume)).await.is_err());
        let record = f.service.sessions.load_record(SID).await.unwrap().unwrap();
        let scope = f
            .service
            .sessions
            .build_agent_session_context(&record.binding())
            .await
            .unwrap();
        let store = f.service.sessions.execution_store.clone().unwrap();
        crate::turns::history::tests::admit_turn(&store, &scope, index, 5, false).await;
        let pending = f.run(request("a", resume)).await.unwrap().deferred.unwrap();
        assert_eq!(pending.state, WorktreeSwitchState::Pending);
        assert_eq!(
            Some(pending),
            f.run(request("retry", resume)).await.unwrap().deferred
        );
        assert!(f.run(request("a", !resume)).await.is_err());
        assert!(f
            .run(Request::Unbind {
                session_id: SID.into()
            })
            .await
            .is_err());
        f.service.recover_worktree_switches().await.unwrap();
        assert_eq!(f.status().await.checkout.is_some(), unbind);
        if index == 0 || unbind {
            f.service
                .add_queued_message(
                    &f.owner,
                    talos_types::MessageQueueAddRequest {
                        session_id: SID.into(),
                        input: talos_types::AgentUserInput {
                            content: vec![talos_types::AgentUserContent::Text {
                                text: "queued exercise".into(),
                            }],
                        },
                    },
                )
                .await
                .unwrap();
        }
        let identity = AgentTurnRef::new(SID, format!("turn-{index}"));
        let mut checkpoint = store.checkpoint(&identity).await.unwrap().unwrap();
        if resume {
            // A later user input must not replace the request that authorized continuation.
            let mut steer = checkpoint.messages[0].clone();
            steer.message_id = "later-input".into();
            checkpoint.last_sequence += 1;
            checkpoint.messages.push(steer.clone());
            store
                .append(
                    &scope,
                    vec![AgentEvent {
                        identity: identity.clone(),
                        sequence: checkpoint.last_sequence,
                        occurred_at: 2,
                        payload: AgentEventPayload::MessageCompleted(steer),
                    }],
                    &checkpoint,
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                store
                    .pending_switch(SID)
                    .await
                    .unwrap()
                    .unwrap()
                    .message
                    .as_deref(),
                Some("message-2")
            );
        }
        checkpoint.last_sequence += 1;
        store
            .append(
                &scope,
                vec![AgentEvent {
                    identity,
                    sequence: checkpoint.last_sequence,
                    occurred_at: 2,
                    payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                        stop_reason: stop,
                    }),
                }],
                &checkpoint,
                Some(agent_protocol::AgentExecutionSettlement::Finished {
                    missing_registration: None,
                    memory_usage: vec![],
                    metrics: Default::default(),
                }),
            )
            .await
            .unwrap();
        let mut early = start_turn_request(SID, "Do not start in the old checkout");
        early.git_placement = Some(talos_types::GitPlacement::CreateBranch {
            name: "too-early".into(),
            base_ref: None,
        });
        assert!(f
            .service
            .start_turn(&f.owner, request_source(), early, None)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ActiveTurnRunning));
        assert!(git(&f.repo, &["branch", "--list", "too-early"])
            .trim()
            .is_empty());
        if index == 4 {
            std::fs::rename(&f.repo, f.repo.with_extension("saved")).unwrap();
            initialize_repository(&f.repo);
        }
        drop(store);

        f.service.recover_worktree_switches().await.unwrap();
        f.service.recover_worktree_switches().await.unwrap();
        let status = f.status().await;
        let done = status.deferred.unwrap();
        let by_id = f
            .run(Request::SwitchStatus {
                session_id: SID.into(),
                operation_id: done.operation_id.clone(),
            })
            .await
            .unwrap();
        assert_eq!(by_id.deferred.as_ref(), Some(&done));
        let missing = f
            .run(Request::SwitchStatus {
                session_id: SID.into(),
                operation_id: "missing".into(),
            })
            .await
            .unwrap();
        assert!(missing.deferred.is_none());
        if index == 4 {
            assert_eq!(done.state, WorktreeSwitchState::Failed);

            assert!(status.unavailable);
            assert_eq!(status.checkout.as_ref(), Some(&f.checkout));
            continue;
        }
        if index != 1 {
            assert_eq!(done.state, WorktreeSwitchState::Applied, "{done:?}");
            let store = f.service.sessions.execution_store.as_ref().unwrap();
            let json:String=sqlx::query_scalar("SELECT request_json FROM turn_admissions WHERE session_id=? AND turn_id<>? ORDER BY first_offset LIMIT 1").bind(SID).bind(format!("turn-{index}")).fetch_one(talos_store::test_fixtures::pool(store)).await.unwrap();
            if resume {
                assert!(json.contains("message message-2"));
                assert!(!json.contains("later-input"));
            }
            let agent_protocol::AgentExecutionCommand::Run { params } =
                serde_json::from_str(&json).unwrap()
            else {
                panic!()
            };
            let target = if unbind { &f.repo } else { &f.checkout };
            assert_eq!(params.context.working_directory.as_ref(), Some(target));
            if resume {
                assert_eq!(
                    params.context.turn_id,
                    format!("turn_switch_{}", done.operation_id)
                );
                let n: i64 = sqlx::query_scalar(
                    "SELECT COUNT(DISTINCT turn_id) FROM turn_admissions WHERE session_id=?",
                )
                .bind(SID)
                .fetch_one(talos_store::test_fixtures::pool(store))
                .await
                .unwrap();
                assert_eq!(n, 2);
            }
            assert_eq!(status.checkout.as_ref(), (!unbind).then_some(&f.checkout));
        } else {
            assert_eq!(done.state, WorktreeSwitchState::Cancelled);
            assert_eq!(status.checkout, None);
        }
    }
}

#[tokio::test]
async fn worktree_removal_preserves_edits_hidden_by_index_flags() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let f = Fixture::new().await;
        let operation = f.propose().await;
        git(&f.checkout, &["update-index", flag, "plan.md"]);
        let file = f.checkout.join("plan.md");
        std::fs::write(&file, "unreported changes").unwrap();
        assert!(f.run(decide(&operation, true)).await.is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "unreported changes");
    }
}

#[tokio::test]
async fn worktree_removal_retries_after_a_persisted_child_turn() {
    use talos_agent_api::{AgentEvent, AgentEventPayload, AgentTurnRef, AgentTurnStarted};
    let f = Fixture::new().await;
    let id = f.propose().await;
    let record = f.service.access.load_session(&f.owner, SID).await.unwrap();
    let mut context = f
        .service
        .sessions
        .build_agent_context(&record, AgentTurnRef::new(SID, "sub-turn"))
        .await
        .unwrap();
    context.session.session_id = "busy-child".into();
    context.tree_identity = talos_types::SessionTreeIdentity::Subagent {
        side: None,
        parent: AgentTurnRef::new(SID, "parent-turn"),
        tree_root_session_id: SID.into(),
        path: "/root/child".parse().unwrap(),
    };
    let event = AgentEvent {
        identity: context.identity(),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    let store = f.service.sessions.execution_store.as_ref().unwrap();
    store
        .admit(
            &context.session,
            &agent_protocol::AgentExecutionCommand::Compaction {
                context: Box::new(context.clone()),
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
    assert_eq!(store.active_worktree_contexts().await.unwrap().len(), 1);
    assert_eq!(
        f.run(decide(&id, true))
            .await
            .unwrap()
            .removal
            .unwrap()
            .state,
        State::Approved
    );
    f.service.recover_worktree_removals().await.unwrap();
    assert!(f.checkout.is_dir());
    assert_eq!(f.status().await.removal.unwrap().state, State::Approved);
    sqlx::query("UPDATE sessions SET active_turn_id=NULL WHERE session_key='busy-child'")
        .execute(talos_store::test_fixtures::pool(store))
        .await
        .unwrap();
    assert!(store.active_worktree_contexts().await.unwrap().is_empty());
    f.service.recover_worktree_removals().await.unwrap();
    assert!(!f.checkout.exists());
    assert_eq!(f.status().await.removal.unwrap().state, State::Removed);
}
