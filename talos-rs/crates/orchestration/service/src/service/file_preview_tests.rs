use super::*;
use talos_types::*;

#[tokio::test]
async fn registered_preview_keeps_actor_ownership_ranges_and_close_lifecycle() {
    let mut config = TalosConfig::default();
    config.storage.files.preview_base_url = Some("https://preview.example.com/".into());
    let (service, _) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        config,
    )
    .await;
    let actor = crate::Actor::regular("preview-owner");
    let other = crate::Actor::regular("other-owner");
    let bytes = Bytes::from_static(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
    let uploaded = service
        .files
        .upload(
            &actor,
            FileUploadRequest {
                filename: "picture.png".into(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: BTreeMap::new(),
            },
            Box::pin(stream::iter([Ok(bytes.clone())])),
        )
        .await
        .unwrap()
        .file;
    let prepared = service
        .prepare_file_preview(
            &actor,
            FilePreviewPrepareRequest {
                source: FilePreviewSource::File {
                    node_id: None,
                    file_id: uploaded.file_id,
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(
        prepared.resource_base_url,
        Some(format!(
            "https://{}.preview.example.com/",
            prepared.preview_id
        ))
    );
    let read = FilePreviewReadRequest {
        preview_id: prepared.preview_id.clone(),
        resource_path: prepared.entry_path.clone(),
        offset: 1,
        limit: 3,
    };
    let content = service
        .read_file_preview(&actor, read.clone())
        .await
        .unwrap();
    assert_eq!(content.data.as_ref(), b"PNG");
    assert!(service
        .read_file_preview(&other, read.clone())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(service
        .close_file_preview(
            &other,
            FilePreviewCloseRequest {
                preview_id: prepared.preview_id.clone()
            }
        )
        .await
        .is_err());
    assert!(
        service
            .close_file_preview(
                &actor,
                FilePreviewCloseRequest {
                    preview_id: prepared.preview_id
                }
            )
            .await
            .unwrap()
            .closed
    );
    assert!(service
        .read_file_preview_capability(read)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn session_preview_uses_saved_directory_and_rechecks_session_access() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("report.html"), b"<p>session</p>").unwrap();
    let (service, _) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        configured_test_config(),
    )
    .await;
    let actor = crate::Actor::regular("preview-owner");
    service
        .create_session(
            &actor,
            create_session_params(
                "preview-session",
                request_source(),
                Some(temp.path().to_owned()),
            ),
        )
        .await
        .unwrap();
    let prepared = service
        .prepare_file_preview(
            &actor,
            FilePreviewPrepareRequest {
                source: FilePreviewSource::SessionPath {
                    session_id: "preview-session".into(),
                    path: "report.html".into(),
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(prepared.metadata.name, "report.html");
    let request = FilePreviewReadRequest {
        preview_id: prepared.preview_id.clone(),
        resource_path: prepared.entry_path,
        offset: 3,
        limit: 7,
    };
    let part = service
        .read_file_preview(&actor, request.clone())
        .await
        .unwrap();
    assert_eq!(part.data.as_ref(), b"session");
    service
        .delete_session(&actor, "preview-session")
        .await
        .unwrap();
    assert!(service.read_file_preview(&actor, request).await.is_err());
    service
        .close_file_preview(
            &actor,
            FilePreviewCloseRequest {
                preview_id: prepared.preview_id,
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn unbound_project_session_previews_files_from_its_project_directory() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let file = root.join("project.md");
    std::fs::write(&file, "# Project file").unwrap();
    let (service, _) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("project-owner");
    let project = service
        .create_project(
            &actor,
            ProjectCreateRequest {
                node_id: None,
                name: "Plain directory".into(),
                directory: root,
            },
        )
        .await
        .unwrap();
    let mut params = create_session_params("project-preview", request_source(), None);
    params.project_id = Some(project.project_id);
    service.create_session(&actor, params).await.unwrap();

    service
        .prepare_file_preview(&actor, session_path("project-preview", &file))
        .await
        .unwrap();
}

fn git(directory: &std::path::Path, args: &[&str]) -> String {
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

fn initialize_repository(path: &std::path::Path) {
    std::fs::create_dir(path).unwrap();
    git(
        path,
        &["init", "--quiet", "--template=", "--initial-branch=main"],
    );
    std::fs::write(path.join("plan.md"), "# Main checkout").unwrap();
    git(path, &["add", "plan.md"]);
    git(path, &["commit", "--quiet", "-m", "Initial"]);
}

fn session_path(session_id: &str, path: &std::path::Path) -> FilePreviewPrepareRequest {
    FilePreviewPrepareRequest {
        source: FilePreviewSource::SessionPath {
            session_id: session_id.into(),
            path: path.to_str().unwrap().into(),
        },
    }
}

async fn open_test_application(database: &std::path::Path) -> TalosService {
    let storage = Arc::new(
        SqliteStorage::new(database.to_str().unwrap())
            .await
            .unwrap(),
    );
    let (service, _) = test_application_with_storage(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        Arc::new(TestAgentCoordinator {
            cancel_mode: TestCancelMode::Cancelled,
            cancelled_turn_ids: Arc::new(Mutex::new(Vec::new())),
            compaction_usage: TokenUsage::default(),
            compaction_error: None,
        }),
        configured_test_config(),
        None,
        storage,
    )
    .await;
    service
}

#[tokio::test]
async fn conversation_worktree_binding_survives_reopen_and_scopes_preview() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let repository = base.join("repository");
    let checkout = base.join("linked");
    initialize_repository(&repository);
    git(
        &repository,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            checkout.to_str().unwrap(),
            "HEAD",
        ],
    );
    std::fs::write(checkout.join("plan.md"), "# Worktree plan").unwrap();

    let database = base.join("sessions.sqlite");
    let service = open_test_application(&database).await;
    let actor = Actor::regular("worktree-owner");
    let project = service
        .create_project(
            &actor,
            ProjectCreateRequest {
                node_id: None,
                name: "Project".into(),
                directory: repository.clone(),
            },
        )
        .await
        .unwrap();
    let unrelated_repository = base.join("unrelated");
    let unrelated_worktree = base.join("unrelated-checkout");
    initialize_repository(&unrelated_repository);
    git(
        &unrelated_repository,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            unrelated_worktree.to_str().unwrap(),
            "HEAD",
        ],
    );
    let session_id = "bound-worktree";
    let mut params = create_session_params(session_id, request_source(), None);
    params.project_id = Some(project.project_id.clone());
    service.create_session(&actor, params).await.unwrap();
    let unrelated = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(
                session_id,
                &format!("Bind existing worktree `{}`", unrelated_worktree.display()),
            ),
            None,
        )
        .await
        .unwrap_err();
    assert!(unrelated.is_code(talos_error::ErrorCode::PermissionDenied));
    let old_preview = service
        .prepare_file_preview(
            &actor,
            session_path(session_id, std::path::Path::new("plan.md")),
        )
        .await
        .unwrap();

    service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(
                session_id,
                &format!("Bind existing worktree `{}`", checkout.display()),
            ),
            None,
        )
        .await
        .unwrap();
    let old_read = service
        .read_file_preview(
            &actor,
            FilePreviewReadRequest {
                preview_id: old_preview.preview_id,
                resource_path: old_preview.entry_path,
                offset: 0,
                limit: 1024,
            },
        )
        .await
        .unwrap_err();
    assert!(old_read.is_code(talos_error::ErrorCode::PermissionDenied));

    // Open a new Service with a separate connection to the same on-disk Session store.
    drop(service);
    let reopened = open_test_application(&database).await;
    let record = reopened
        .access
        .load_session(&actor, session_id)
        .await
        .unwrap();
    assert_eq!(
        record.project_id.as_deref(),
        Some(project.project_id.as_str())
    );
    assert_eq!(
        reopened
            .get_session(&actor, session_id)
            .await
            .unwrap()
            .current_directory
            .as_deref(),
        Some(checkout.as_path()),
    );
    let turn = AgentTurnRef::new(session_id, "resume");
    let context = reopened
        .sessions
        .build_agent_context(&record, turn.clone())
        .await
        .unwrap();
    assert_eq!(
        context.working_directory.as_deref(),
        Some(checkout.as_path())
    );

    let preview = reopened
        .prepare_file_preview(&actor, session_path(session_id, &checkout.join("plan.md")))
        .await
        .unwrap();
    let content = reopened
        .read_file_preview(
            &actor,
            FilePreviewReadRequest {
                preview_id: preview.preview_id,
                resource_path: preview.entry_path,
                offset: 0,
                limit: 1024,
            },
        )
        .await
        .unwrap();
    assert_eq!(content.data.as_ref(), b"# Worktree plan");
    #[cfg(unix)]
    std::os::unix::fs::symlink(repository.join("plan.md"), checkout.join("escape.md")).unwrap();
    for outside in [
        repository.join("plan.md"),
        std::path::PathBuf::from("../repository/plan.md"),
        #[cfg(unix)]
        checkout.join("escape.md"),
    ] {
        let preview = reopened
            .prepare_file_preview(&actor, session_path(session_id, &outside))
            .await
            .unwrap();
        let content = reopened
            .read_file_preview(
                &actor,
                FilePreviewReadRequest {
                    preview_id: preview.preview_id,
                    resource_path: preview.entry_path,
                    offset: 0,
                    limit: 1024,
                },
            )
            .await
            .unwrap();
        assert_eq!(content.data.as_ref(), b"# Main checkout");
    }

    git(
        &repository,
        &["worktree", "remove", "--force", checkout.to_str().unwrap()],
    );
    let execution_error = reopened
        .sessions
        .build_agent_context(&record, turn)
        .await
        .unwrap_err();
    reopened
        .prepare_file_preview(
            &actor,
            session_path(session_id, &repository.join("plan.md")),
        )
        .await
        .unwrap();
    let preview_error = reopened
        .prepare_file_preview(
            &actor,
            session_path(session_id, std::path::Path::new("plan.md")),
        )
        .await
        .unwrap_err();
    for error in [execution_error, preview_error] {
        assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
        assert!(error
            .to_api_error()
            .message
            .contains("Current working directory missing"));
    }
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
    let (service, _) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        configured_test_config(),
    )
    .await;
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
    service
        .sessions
        .apply_git_placement(
            &session,
            GitPlacement::BindWorktree {
                checkout: linked.clone(),
            },
            uuid::Uuid::new_v4(),
        )
        .await
        .unwrap();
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
async fn requested_branch_placement_updates_the_session_checkout_on_send() {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().canonicalize().unwrap().join("repository");
    initialize_repository(&repository);
    let (service, _) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        configured_test_config(),
    )
    .await;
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
    assert!(record.worktree_binding.is_none());
    let (notices, starts_with_notice) = git_timeline(&service, &record.id).await;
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
    let (service, _) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        configured_test_config(),
    )
    .await;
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
            git(&repository, &["branch", "-d", "already-exists"]);
        }
    }
    assert_eq!(
        git(&repository, &["branch", "--show-current"]).trim(),
        "main"
    );
    let (notices, _) = git_timeline(&service, session_id).await;
    assert!(matches!(
        notices.as_slice(),
        [
            talos_agent_api::GitPlacementStatus::Started,
            talos_agent_api::GitPlacementStatus::Failed { .. },
        ]
    ));
}

#[tokio::test]
async fn implicit_worktree_retry_finishes_the_notice_after_binding() {
    use crate::turn::StartTurnReservation;
    use talos_agent_api::{
        AgentSystemNotice, GitPlacementAction, GitPlacementNotice, GitPlacementStatus,
        SystemNoticeContent, TimelineSystemNotice,
    };
    use talos_store::session::AgentExecutionStore;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repository = root.join("repository");
    initialize_repository(&repository);
    let config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(root.join(".talos")));
    let (service, store) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        config,
    )
    .await;
    let actor = Actor::regular("worktree-retry-owner");
    let session_id = "retry-bound-worktree";
    service
        .create_session(
            &actor,
            create_session_params(session_id, request_source(), Some(repository)),
        )
        .await
        .unwrap();
    let key = "worktree-retry";
    let request = start_turn_request(session_id, "Use a worktree to implement the change.");
    let StartTurnReservation::Ready(prepared) = service
        .turns
        .reserve_start_turn(&request, Some(key), std::time::Duration::ZERO)
        .await
        .unwrap()
    else {
        panic!("The first placement must reserve the Turn");
    };
    let operation_id =
        uuid::Uuid::parse_str(prepared.turn_id.strip_prefix("turn_").unwrap()).unwrap();
    store
        .append_timeline_notice(TimelineSystemNotice {
            identity: AgentTurnRef::new(session_id, &prepared.turn_id),
            occurred_at: 1,
            notice: AgentSystemNotice {
                level: TalosTimelineNoticeLevel::Info,
                content: SystemNoticeContent::GitPlacement(GitPlacementNotice {
                    operation_id: operation_id.to_string(),
                    action: GitPlacementAction::Worktree,
                    status: GitPlacementStatus::Started,
                }),
            },
        })
        .await
        .unwrap();
    let session = service
        .access
        .load_session(&actor, session_id)
        .await
        .unwrap();
    let (_, checkout) = service
        .sessions
        .apply_git_placement(
            &session,
            GitPlacement::CreateWorktree { base_ref: None },
            operation_id,
        )
        .await
        .unwrap();
    store
        .release_command(prepared.command.unwrap())
        .await
        .unwrap();

    service
        .start_turn(&actor, request_source(), request, Some(key.into()))
        .await
        .unwrap();
    let (notices, _) = git_timeline(&service, session_id).await;
    assert!(matches!(notices.as_slice(), [
        GitPlacementStatus::Started,
        GitPlacementStatus::Succeeded { checkout: Some(path), .. },
    ] if Some(path.as_str()) == checkout.to_str()));
}

async fn git_timeline(
    service: &TalosService,
    session_id: &str,
) -> (Vec<talos_agent_api::GitPlacementStatus>, bool) {
    use talos_agent_api::{SystemNoticeContent, TimelineEventPayload};
    let recovery = service
        .events
        .recover_timeline(session_id, None, 32)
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
async fn cli_conversation_rebinds_an_idle_session_to_a_named_checkout_from_selected_ref() {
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
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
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
    service
        .sessions
        .apply_git_placement(
            &old_session,
            GitPlacement::BindWorktree {
                checkout: old_checkout.clone(),
            },
            uuid::Uuid::new_v4(),
        )
        .await
        .unwrap();
    let request = start_turn_request(
        session_id,
        "Create a new worktree from origin/main, then open plan.md.",
    );
    service
        .start_turn(&actor, source, request, None)
        .await
        .unwrap();
    let record = service
        .access
        .load_session(&actor, session_id)
        .await
        .unwrap();
    let binding = record.worktree_binding.unwrap();
    assert!(binding
        .checkout_root
        .starts_with(talos_home.join("worktrees")));
    assert_eq!(
        std::fs::read(old_checkout.join("plan.md")).unwrap(),
        b"# Uncommitted old worktree"
    );
    let branch = git(&binding.checkout_root, &["branch", "--show-current"]);
    let (notices, _) = git_timeline(&service, session_id).await;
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
async fn registered_office_preview_rejects_an_unavailable_selected_worker() {
    let (service, _) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        configured_test_config(),
    )
    .await;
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
                    node_id: Some("missing-worker".into()),
                },
            },
        )
        .await;
    assert!(result
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
}
