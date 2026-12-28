use crate::test_support::service_fixture::*;
use crate::{Actor, TalosService};
use talos_types::*;

pub(crate) fn git(directory: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(directory)
        .args([
            "-c",
            "user.name=Talos Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Git {:?}: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

pub(crate) fn initialize_repository(path: &std::path::Path) {
    std::fs::create_dir(path).unwrap();
    git(
        path,
        &["init", "--quiet", "--template=", "--initial-branch=main"],
    );
    std::fs::write(path.join("plan.md"), "# Main checkout").unwrap();
    git(path, &["add", "plan.md"]);
    git(path, &["commit", "--quiet", "-m", "Initial"]);
}

#[tokio::test]
async fn git_context_is_scoped_to_the_project_owner_and_uses_the_session_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repository");
    let linked = root.join("linked");
    initialize_repository(&repo);
    git(
        &repo,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "feature/linked",
            linked.to_str().unwrap(),
        ],
    );
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("git-owner");
    let project = service
        .create_project(
            &actor,
            ProjectCreateRequest {
                node_id: None,
                name: "Git project".into(),
                directory: repo.clone(),
            },
        )
        .await
        .unwrap();
    let project_request = GitCheckoutRequest {
        source: GitCheckoutSource::Project {
            project_id: project.project_id.clone(),
        },
    };
    assert!(service
        .read_git_checkout(&Actor::regular("stranger"), project_request.clone())
        .await
        .is_err());
    let context = service
        .read_git_checkout(&actor, project_request)
        .await
        .unwrap()
        .checkout
        .unwrap();
    assert_eq!(context.current_branch.as_deref(), Some("refs/heads/main"));
    let session_id = "git-context-session";
    let mut create = create_session_params(session_id, request_source(), None);
    create.project_id = Some(project.project_id);
    service.create_session(&actor, create).await.unwrap();
    let session = service
        .access
        .load_session(&actor, session_id)
        .await
        .unwrap();
    place(
        &service,
        &session,
        GitPlacement::BindWorktree {
            checkout: linked.clone(),
        },
    )
    .await;
    let status = service
        .manage_system_worktree(
            "host",
            GitWorktreeRequest::Status {
                session_id: session_id.into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(status.checkout.as_ref(), Some(&linked));
    let context = service
        .read_git_checkout(
            &actor,
            GitCheckoutRequest {
                source: GitCheckoutSource::Session {
                    session_id: session_id.into(),
                },
            },
        )
        .await
        .unwrap()
        .checkout
        .unwrap();
    assert_eq!(context.checkout_root, linked.to_str().unwrap());
    assert_eq!(
        context.current_branch.as_deref(),
        Some("refs/heads/feature/linked")
    );
}

#[tokio::test]
async fn worktree_management_recovers_a_move_and_preserves_the_claim_on_failure() {
    use GitWorktreeRequest as Request;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repository");
    let other = root.join("other");
    let old = root.join("old");
    let moved = root.join("moved");
    let busy = root.join("busy");
    let foreign = root.join("foreign");
    initialize_repository(&repo);
    initialize_repository(&other);
    for (repository, checkout) in [(&repo, &old), (&repo, &busy), (&other, &foreign)] {
        git(repository, &["worktree", "add", checkout.to_str().unwrap()]);
    }
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("owner");
    for (id, checkout) in [("first", &old), ("second", &busy)] {
        service
            .create_session(
                &actor,
                create_session_params(id, request_source(), Some(repo.clone())),
            )
            .await
            .unwrap();
        let record = service.access.load_session(&actor, id).await.unwrap();
        place(
            &service,
            &record,
            GitPlacement::BindWorktree {
                checkout: checkout.clone(),
            },
        )
        .await;
    }
    git(
        &repo,
        &[
            "worktree",
            "move",
            old.to_str().unwrap(),
            moved.to_str().unwrap(),
        ],
    );
    let status = Request::Status {
        session_id: "first".into(),
    };
    assert!(service
        .manage_git_worktree(&Actor::regular("stranger"), status.clone())
        .await
        .is_err());
    let list = service
        .manage_git_worktree(
            &actor,
            Request::List {
                session_id: "first".into(),
            },
        )
        .await
        .unwrap();
    assert!(list.unavailable);
    assert!(list
        .worktrees
        .iter()
        .any(|entry| entry.checkout == moved && entry.session_id.is_none()));
    assert!(list
        .worktrees
        .iter()
        .any(|entry| entry.checkout == busy && entry.session_id.as_deref() == Some("second")));
    let rebind = |checkout| Request::Rebind {
        session_id: "first".into(),
        checkout,
    };
    for invalid in [foreign, busy, repo.clone()] {
        assert!(service
            .manage_git_worktree(&actor, rebind(invalid))
            .await
            .is_err());
        let saved = service
            .manage_git_worktree(&actor, status.clone())
            .await
            .unwrap();
        assert!(saved.unavailable);
        assert_eq!(saved.checkout.as_ref(), Some(&old));
    }
    let repaired = service
        .manage_git_worktree(&actor, rebind(moved.clone()))
        .await
        .unwrap();
    assert!(!repaired.unavailable);
    assert_eq!(repaired.checkout, Some(moved.clone()));
    let record = service.access.load_session(&actor, "first").await.unwrap();
    assert_eq!(
        service
            .sessions
            .resolve_working_directory(&record)
            .await
            .unwrap(),
        Some(moved.clone())
    );
    let cleared = service
        .manage_git_worktree(
            &actor,
            Request::Unbind {
                session_id: "first".into(),
            },
        )
        .await
        .unwrap();
    assert!(!cleared.unavailable && cleared.checkout.is_none());
    assert!(moved.join("plan.md").exists());
    assert_eq!(
        service
            .sessions
            .resolve_working_directory(&record)
            .await
            .unwrap(),
        Some(repo)
    );
}

#[tokio::test]
async fn admission_keeps_a_removed_checkout_pinned_without_blocking_chat() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repository");
    let checkout = root.join("removed");
    initialize_repository(&repo);
    git(&repo, &["worktree", "add", checkout.to_str().unwrap()]);
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("chat-owner");
    let id = "removed-checkout";
    service
        .create_session(
            &actor,
            create_session_params(id, request_source(), Some(repo.clone())),
        )
        .await
        .unwrap();
    let record = service.access.load_session(&actor, id).await.unwrap();
    place(
        &service,
        &record,
        GitPlacement::BindWorktree {
            checkout: checkout.clone(),
        },
    )
    .await;
    git(&repo, &["worktree", "remove", checkout.to_str().unwrap()]);
    let reopened = service.access.load_session(&actor, id).await.unwrap();
    assert!(service
        .sessions
        .resolve_working_directory(&reopened)
        .await
        .is_err());
    let context = service
        .sessions
        .build_agent_context(&reopened, talos_agent_api::AgentTurnRef::new(id, "chat"))
        .await
        .unwrap();
    assert_eq!(context.working_directory, Some(checkout));
    service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(id, "Keep chatting."),
            None,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn requested_branch_placement_updates_the_session_checkout_on_send() {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().canonicalize().unwrap().join("repository");
    initialize_repository(&repository);
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("branch-owner");
    let mut request = start_turn_request("typed-branch-placement", "Implement the change.");
    request.current_directory = Some(repository.clone());
    request.git_placement = Some(GitPlacement::CreateBranch {
        name: "feature/session-placement".into(),
        base_ref: Some("refs/heads/main".into()),
    });
    service
        .start_turn(
            &actor,
            request_source(),
            request.clone(),
            Some("branch-placement".into()),
        )
        .await
        .unwrap();
    service
        .start_turn(
            &actor,
            request_source(),
            request,
            Some("branch-placement".into()),
        )
        .await
        .unwrap();
    assert_eq!(
        git(&repository, &["branch", "--show-current"]).trim(),
        "feature/session-placement"
    );
    let record = service
        .access
        .load_session(&actor, "typed-branch-placement")
        .await
        .unwrap();
    assert!(service
        .sessions
        .execution_worktree_snapshot(&record)
        .await
        .unwrap()
        .is_none());
    let (notices, starts_with_notice) = git_timeline(&service, &actor, &record.id).await;
    assert!(matches!(notices.as_slice(), [
        talos_agent_api::GitPlacementStatus::Started,
        talos_agent_api::GitPlacementStatus::Succeeded { branch, checkout: None },
    ] if branch == "feature/session-placement"));
    assert!(starts_with_notice);
}

#[tokio::test]
async fn failed_branch_creation_keeps_checkout_and_one_terminal_notice_on_retry() {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().canonicalize().unwrap().join("repository");
    initialize_repository(&repository);
    git(&repository, &["branch", "already-exists"]);
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("branch-owner");
    let session_id = "failed-branch-placement";
    let mut request = start_turn_request(session_id, "Implement the change.");
    request.current_directory = Some(repository.clone());
    request.git_placement = Some(GitPlacement::CreateBranch {
        name: "already-exists".into(),
        base_ref: None,
    });
    for attempt in 0..2 {
        let error = service
            .start_turn(
                &actor,
                request_source(),
                request.clone(),
                Some("branch".into()),
            )
            .await
            .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::Conflict));
        if attempt == 0 {
            // The binding creator lost admission and resumed after the competing
            // placement failed. Its rollback must preserve the original notices.
            service
                .rollback_first_turn(
                    session_id,
                    &talos_error::TalosError::new(
                        talos_error::ErrorCode::ActiveTurnRunning,
                        "Competing first send",
                    ),
                )
                .await;
            assert_eq!(git_timeline(&service, &actor, session_id).await.0.len(), 2);
            git(&repository, &["branch", "-d", "already-exists"]);
        }
    }
    assert_eq!(
        git(&repository, &["branch", "--show-current"]).trim(),
        "main"
    );
    let (notices, _) = git_timeline(&service, &actor, session_id).await;
    assert!(matches!(
        notices.as_slice(),
        [
            talos_agent_api::GitPlacementStatus::Started,
            talos_agent_api::GitPlacementStatus::Failed { .. },
        ]
    ));
}

#[tokio::test]
async fn execution_receipt_recovers_a_missing_product_result_notice() {
    use talos_agent_api::GitPlacementStatus;
    use talos_storage::Storage;

    for stage in ["started", "finished"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repository = root.join("repository");
        initialize_repository(&repository);
        let config = configured_test_config()
            .with_runtime_paths(talos_config::TalosPaths::from_home(root.join(".talos")));
        let storage = Arc::new(
            SqliteStorage::new_with_max_connections(":memory:", 1)
                .await
                .unwrap(),
        );
        let (service, _, _journal) = test_application_with_execution_storage(
            TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
            config,
            None,
            storage.clone(),
            None,
        )
        .await;
        let execution_storage = storage.clone();
        let status = if stage == "finished" {
            "succeeded"
        } else {
            "started"
        };
        execution_storage
            .execute(
                &format!(
                    "CREATE TRIGGER fail_placement_result BEFORE INSERT ON timeline
         WHEN json_extract(NEW.notice_json, '$.notice.content.type') = 'gitPlacement'
          AND json_extract(NEW.notice_json, '$.notice.content.data.status.kind') = '{status}'
         BEGIN SELECT RAISE(FAIL, 'placement result unavailable'); END"
                ),
                &[],
            )
            .await
            .unwrap();
        let actor = Actor::regular("worktree-retry-owner");
        let session_id = "retry-bound-worktree";
        if stage == "finished" {
            service
                .create_session(
                    &actor,
                    create_session_params(session_id, request_source(), Some(repository.clone())),
                )
                .await
                .unwrap();
        }
        let key = "worktree-retry";
        let mut request = start_turn_request(session_id, "Implement the change.");
        request.current_directory = Some(repository.clone());
        request.git_placement = Some(GitPlacement::CreateWorktree {
            branch_name: None,
            base_ref: None,
        });
        service
            .start_turn(&actor, request_source(), request.clone(), Some(key.into()))
            .await
            .unwrap_err();
        execution_storage
            .execute("DROP TRIGGER fail_placement_result", &[])
            .await
            .unwrap();

        service
            .start_turn(&actor, request_source(), request, Some(key.into()))
            .await
            .unwrap();
        let checkout = service
            .read_git_checkout(
                &actor,
                GitCheckoutRequest {
                    source: GitCheckoutSource::Session {
                        session_id: session_id.into(),
                    },
                },
            )
            .await
            .unwrap()
            .checkout
            .expect("the retry bound its worktree")
            .checkout_root;
        assert_ne!(checkout, repository.to_str().unwrap());
        assert_eq!(
            git(&repository, &["worktree", "list", "--porcelain"])
                .matches("worktree ")
                .count(),
            2
        );
        let (notices, _) = git_timeline(&service, &actor, session_id).await;
        assert!(matches!(notices.as_slice(), [
        GitPlacementStatus::Started,
        GitPlacementStatus::Succeeded { checkout: Some(path), .. },
    ] if path == &checkout));
    }
}

#[tokio::test]
async fn failed_execution_replays_the_committed_worktree_without_allocating_another() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repository = root.join("repository");
    initialize_repository(&repository);
    let config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(root.join(".talos")));
    let (service, _) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        config,
    )
    .await;
    let actor = Actor::regular("worktree-owner");
    let mut request = start_turn_request("worktree-admission-retry", "Implement the change.");
    request.current_directory = Some(repository.clone());
    request.git_placement = Some(GitPlacement::CreateWorktree {
        branch_name: None,
        base_ref: None,
    });
    let mut first_checkout = None;
    for _ in 0..2 {
        service
            .start_turn(
                &actor,
                request_source(),
                request.clone(),
                Some("placement-retry".into()),
            )
            .await
            .unwrap();
        service.drain_execution_delivery().await;
        let checkout = service
            .read_git_checkout(
                &actor,
                GitCheckoutRequest {
                    source: GitCheckoutSource::Session {
                        session_id: request.session_id.clone(),
                    },
                },
            )
            .await
            .unwrap()
            .checkout
            .unwrap()
            .checkout_root;
        if let Some(first) = &first_checkout {
            assert_eq!(&checkout, first);
        } else {
            first_checkout = Some(checkout);
        }
    }
    assert_eq!(
        git(&repository, &["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        2
    );
    assert_eq!(
        git_timeline(&service, &actor, &request.session_id)
            .await
            .0
            .len(),
        2
    );
}

async fn git_timeline(
    service: &TalosService,
    actor: &Actor,
    session_id: &str,
) -> (Vec<talos_agent_api::GitPlacementStatus>, bool) {
    use talos_agent_api::{SystemNoticeContent, TimelineEventPayload};
    let recovery = service
        .recover_timeline(
            actor,
            talos_types::RecoverTimelineRequest {
                session_id: session_id.into(),
                after_event_id: None,
                replay_limit: Some(32),
            },
        )
        .await
        .unwrap();
    let starts_with_notice = recovery
        .replay
        .events
        .first()
        .is_some_and(|event| matches!(event.event, TimelineEventPayload::SystemNotice(_)));
    let notices = recovery
        .replay
        .events
        .into_iter()
        .filter_map(|event| match event.event {
            TimelineEventPayload::SystemNotice(notice) => match notice.notice.content {
                SystemNoticeContent::GitPlacement(data) => Some(data.status),
                _ => None,
            },
            _ => None,
        })
        .collect();
    (notices, starts_with_notice)
}

#[tokio::test]
async fn typed_request_rebinds_an_idle_session_to_a_named_checkout_from_selected_ref() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let remote = base.join("remote");
    let repository = base.join("repository");
    initialize_repository(&remote);
    git(
        &base,
        &[
            "clone",
            "--quiet",
            remote.to_str().unwrap(),
            repository.to_str().unwrap(),
        ],
    );
    std::fs::write(remote.join("plan.md"), "# Latest remote main").unwrap();
    git(
        &remote,
        &["commit", "--quiet", "-am", "Advance remote main"],
    );

    git(&repository, &["fetch", "--quiet", "origin"]);
    let talos_home = base.join(".talos");
    let config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(talos_home.clone()));
    let (service, _) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        config,
    )
    .await;
    let actor = Actor::regular("worktree-owner");
    let session_id = "cli-worktree";
    let old_checkout = base.join("old-checkout");
    git(
        &repository,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            old_checkout.to_str().unwrap(),
        ],
    );
    std::fs::write(old_checkout.join("plan.md"), "# Uncommitted old worktree").unwrap();
    let source = SessionSource::new(SessionSourceType::Cli, SessionSourceProvider::Cli);
    service
        .create_session(
            &actor,
            create_session_params(session_id, source.clone(), Some(repository.clone())),
        )
        .await
        .unwrap();
    let old_session = service
        .access
        .load_session(&actor, session_id)
        .await
        .unwrap();
    place(
        &service,
        &old_session,
        GitPlacement::BindWorktree {
            checkout: old_checkout.clone(),
        },
    )
    .await;
    let mut request = start_turn_request(session_id, "Open plan.md.");
    request.git_placement = Some(GitPlacement::CreateWorktree {
        branch_name: None,
        base_ref: Some("refs/remotes/origin/main".into()),
    });
    service
        .start_turn(&actor, source, request, None)
        .await
        .unwrap();
    let record = service
        .access
        .load_session(&actor, session_id)
        .await
        .unwrap();
    let binding = service
        .sessions
        .execution_worktree_binding(&record)
        .await
        .unwrap()
        .unwrap();
    assert!(binding
        .checkout_root
        .starts_with(talos_home.join("worktrees")));
    assert_eq!(
        std::fs::read(old_checkout.join("plan.md")).unwrap(),
        b"# Uncommitted old worktree"
    );
    let branch = git(&binding.checkout_root, &["branch", "--show-current"]);
    let (notices, _) = git_timeline(&service, &actor, session_id).await;
    assert!(matches!(notices.as_slice(), [
        talos_agent_api::GitPlacementStatus::Started,
        talos_agent_api::GitPlacementStatus::Succeeded { branch: published, checkout: Some(path) },
    ] if branch.trim() == published && binding.checkout_root.to_str() == Some(path.as_str())));

    assert_eq!(
        git(&binding.checkout_root, &["rev-parse", "HEAD"]),
        git(&remote, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        std::fs::read(repository.join("plan.md")).unwrap(),
        b"# Main checkout"
    );
}

#[tokio::test]
async fn registered_office_preview_rejects_an_unavailable_selected_computer() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("preview-owner");
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../talos-e2e/fixtures/resource-preview/matrix-word.docx");
    let bytes = Bytes::from(std::fs::read(fixture).unwrap());
    let uploaded = service
        .files
        .upload(
            &actor,
            FileUploadRequest {
                filename: "report.docx".into(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: BTreeMap::new(),
            },
            Box::pin(stream::iter([Ok(bytes)])),
        )
        .await
        .unwrap()
        .file;
    let result = service
        .prepare_file_preview(
            &actor,
            FilePreviewPrepareRequest {
                source: FilePreviewSource::File {
                    file_id: uploaded.file_id,
                    node_id: Some("missing-computer".into()),
                },
            },
        )
        .await;
    assert!(result
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
}

async fn place(
    service: &TalosService,
    session: &talos_store::session::SessionRecord,
    placement: GitPlacement,
) {
    service
        .sessions
        .worktree_result(session, WorktreeCommand::Place { placement })
        .await
        .unwrap();
}

#[tokio::test]
async fn system_worktree_uses_each_local_sessions_saved_owner_and_existing_checkout_service() {
    use GitWorktreeRequest as Request;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repository");
    initialize_repository(&repo);
    let (mut service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    for id in ["alice", "bob"] {
        let owner = Actor::regular(id);
        let checkout = root.join(id);
        git(&repo, &["worktree", "add", checkout.to_str().unwrap()]);
        service
            .create_session(
                &owner,
                create_session_params(id, request_source(), Some(repo.clone())),
            )
            .await
            .unwrap();
        let status = Request::Status {
            session_id: id.into(),
        };
        assert!(service
            .manage_system_worktree(" ", status.clone())
            .await
            .is_err());
        assert!(service
            .manage_git_worktree(&Actor::regular("stranger"), status.clone())
            .await
            .is_err());
        let list = service
            .manage_system_worktree(
                "host",
                Request::List {
                    session_id: id.into(),
                },
            )
            .await
            .unwrap();
        assert!(list
            .worktrees
            .iter()
            .any(|entry| entry.checkout == checkout));
        let bound = service
            .manage_system_worktree(
                "host",
                Request::Rebind {
                    session_id: id.into(),
                    checkout: checkout.clone(),
                },
            )
            .await
            .unwrap();
        assert_eq!(bound.checkout.as_ref(), Some(&checkout));
        assert_eq!(
            service
                .manage_git_worktree(&owner, status.clone())
                .await
                .unwrap(),
            bound
        );
        assert_eq!(
            service
                .manage_system_worktree("host", status)
                .await
                .unwrap(),
            bound
        );
        let unbound = service
            .manage_system_worktree(
                "host",
                Request::Unbind {
                    session_id: id.into(),
                },
            )
            .await
            .unwrap();
        assert!(unbound.checkout.is_none());
        assert!(checkout.join("plan.md").is_file());
    }
    service.runtime_policy = RuntimePolicy::PersonalDesktop;
    assert!(service
        .manage_system_worktree(
            "host",
            Request::Status {
                session_id: "alice".into()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn system_worktree_rejects_nonstandard_private_and_inherited_sessions() {
    let (service, _, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("owner");
    for id in ["parent", "child", "private", "primary", "work", "history"] {
        service
            .create_session(&actor, create_session_params(id, request_source(), None))
            .await
            .unwrap();
    }
    mark_private_member(&journal, "private").await;
    let pool = talos_store::test_fixtures::pool(&journal);
    for sql in [
        "UPDATE sessions SET tree_root_session_id = 'parent' WHERE session_key = 'child'",
        "UPDATE sessions SET kind = session_key WHERE session_key IN ('primary','work')",
        "UPDATE sessions SET read_only = 1 WHERE session_key = 'history'",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    assert!(service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "child".into()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    for id in ["child", "private", "primary", "work", "history", "absent"] {
        let error = service
            .manage_system_worktree(
                "host",
                GitWorktreeRequest::Status {
                    session_id: id.into(),
                },
            )
            .await
            .unwrap_err();
        let code = if id == "history" {
            ErrorCode::InvalidRequest
        } else {
            ErrorCode::PermissionDenied
        };
        assert!(error.is_code(code), "{id}: {error}");
    }
}
