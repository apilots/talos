use super::{
    git_placement_tests::{git, initialize_repository},
    *,
};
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
    let worker = Arc::new(
        talos_store::execution::WorkerExecutionStore::open(
            &database.with_extension("worker.sqlite"),
        )
        .await
        .unwrap(),
    );
    let config = configured_test_config();
    let environment = Arc::new(
        crate::WorkerEnvironmentService::new(
            Arc::new(std::sync::RwLock::new(config.clone())),
            Some(std::env::temp_dir()),
        )
        .with_worktrees(Arc::new(crate::WorkerWorktreeService::new(
            worker,
            config.talos_paths().talos_home.clone(),
        ))),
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
        config,
        Some(environment),
        storage,
    )
    .await;
    service
}

#[tokio::test]
async fn worker_worktree_binding_survives_reopen_and_scopes_preview() {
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
            StartTurnRequest {
                agent_id: None,
                git_placement: Some(GitPlacement::BindWorktree {
                    checkout: unrelated_worktree.clone(),
                }),
                ..start_turn_request(session_id, "Inspect plan.md.")
            },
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
            StartTurnRequest {
                agent_id: None,
                git_placement: Some(GitPlacement::BindWorktree {
                    checkout: checkout.clone(),
                }),
                ..start_turn_request(session_id, "Inspect plan.md.")
            },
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
            .sessions
            .resolve_working_directory(&record)
            .await
            .unwrap()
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

    let relative = reopened
        .prepare_file_preview(
            &actor,
            session_path(session_id, std::path::Path::new("plan.md")),
        )
        .await
        .unwrap();
    std::fs::rename(checkout.join(".git"), checkout.join("saved-git")).unwrap();
    let retained = reopened
        .read_file_preview(
            &actor,
            FilePreviewReadRequest {
                preview_id: relative.preview_id,
                resource_path: relative.entry_path,
                offset: 0,
                limit: 1024,
            },
        )
        .await
        .unwrap();
    std::fs::rename(checkout.join("saved-git"), checkout.join(".git")).unwrap();
    assert_eq!(retained.data.as_ref(), b"# Worktree plan");

    std::fs::write(
        checkout.join("index.html"),
        "<link rel=stylesheet href=style.css>",
    )
    .unwrap();
    std::fs::write(checkout.join("style.css"), "body { color: red; }").unwrap();
    let document = reopened
        .prepare_file_preview(
            &actor,
            session_path(session_id, &checkout.join("index.html")),
        )
        .await
        .unwrap();
    let asset = reopened
        .read_file_preview(
            &actor,
            FilePreviewReadRequest {
                preview_id: document.preview_id,
                resource_path: "style.css".into(),
                offset: 0,
                limit: 1024,
            },
        )
        .await
        .unwrap();
    assert_eq!(asset.data.as_ref(), b"body { color: red; }");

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
