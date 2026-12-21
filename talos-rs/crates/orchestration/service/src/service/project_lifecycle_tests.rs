use super::*;
use talos_store::project::ProjectStore;

#[tokio::test]
async fn project_delete_is_blocked_until_owned_files_are_removed() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "Project with file".to_string(),
                directory: directory.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    let uploaded = service
        .files
        .upload(
            &actor,
            project_upload(&project.project_id),
            Box::pin(stream::iter([Ok(Bytes::from_static(b"# report"))])),
        )
        .await
        .unwrap();
    assert_project_deletion(&service, &actor, &project.project_id, uploaded.file.file_id).await;
}

fn project_upload(id: &str) -> talos_types::FileUploadRequest {
    talos_types::FileUploadRequest {
        filename: "report.md".into(),
        scope: talos_types::FileScope::Project {
            project_id: id.into(),
        },
        tags: vec![],
        metadata: Default::default(),
    }
}

async fn assert_project_deletion(
    service: &TalosService,
    actor: &Actor,
    project_id: &str,
    file_id: String,
) {
    assert!(service
        .delete_project(actor, project_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        service
            .get_project(actor, project_id)
            .await
            .unwrap()
            .project_id,
        project_id
    );
    service
        .files
        .delete(actor, talos_types::FileDeleteRequest { file_id })
        .await
        .unwrap();
    service.delete_project(actor, project_id).await.unwrap();
}

pub(super) async fn registered_node(
    service: &TalosService,
    actor: &Actor,
    node_type: talos_types::NodeType,
) -> String {
    let registered = service
        .nodes
        .create_node(
            actor,
            crate::CreateNodeRequest {
                display_name: "Offline Worker".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let principal = service
        .nodes
        .server()
        .unwrap()
        .authenticate_registration(&agent_protocol::NodeAuth {
            node_id: registered.node.node_id.clone(),
            token: registered.credential.token,
        })
        .await
        .unwrap();
    service
        .nodes
        .server()
        .unwrap()
        .register(
            &principal,
            agent_protocol::RegisterParams {
                node_type,
                system_info: None,
                deployments: vec![agent_protocol::Deployment {
                    agent_id: "default".into(),
                }],
            },
        )
        .await
        .unwrap();
    registered.node.node_id
}

#[tokio::test]
async fn offline_remote_project_keeps_binding() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let projects = StorageProjectStore::new(storage).await.unwrap();
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let remote = registered_node(&service, &actor, talos_types::NodeType::Managed).await;
    let project = projects
        .create_project_on_node(
            "Retained project",
            directory.path(),
            &actor.user_id,
            &remote,
        )
        .await
        .unwrap();
    let unavailable = talos_error::ErrorCode::ServiceUnavailable;
    assert!(service
        .get_project(&actor, &project.project_id)
        .await
        .unwrap_err()
        .is_code(unavailable));
    assert!(service
        .list_projects(
            &actor,
            talos_types::ProjectListRequest {
                node_id: Some(remote)
            }
        )
        .await
        .unwrap_err()
        .is_code(unavailable));
    assert!(service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap_err()
        .is_code(unavailable));
    let retained = projects
        .get_project(&project.project_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retained.execution_node_id, project.execution_node_id);
    assert_eq!(retained.user_id, project.user_id);
    assert!(retained.name.is_empty() && retained.directory.as_os_str().is_empty());
}

#[tokio::test]
async fn embedded_project_details_are_owned_by_worker() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let projects = StorageProjectStore::new(storage).await.unwrap();
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "Original".into(),
                directory: directory.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    let first = service
        .get_project(&actor, &project.project_id)
        .await
        .unwrap();
    assert_eq!(first.name, "Original");
    assert_eq!(first.directory, directory.path().canonicalize().unwrap());
    let binding = projects
        .get_project(&project.project_id)
        .await
        .unwrap()
        .unwrap();
    assert!(binding.name.is_empty());
    assert!(binding.directory.as_os_str().is_empty());
    let renamed = service
        .patch_project(
            &actor,
            &project.project_id,
            talos_types::ProjectPatch {
                name: Some("Updated".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "Updated");
    assert_eq!(renamed.directory, directory.path().canonicalize().unwrap());
    assert_eq!(
        service
            .get_project(&actor, &project.project_id)
            .await
            .unwrap(),
        renamed
    );
    assert_eq!(
        service
            .list_projects(
                &actor,
                talos_types::ProjectListRequest {
                    node_id: Some("embedded".into()),
                }
            )
            .await
            .unwrap(),
        vec![renamed]
    );
    assert!(service
        .delete_project(&Actor::regular("other-user"), &project.project_id)
        .await
        .is_err());
    service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap();
    assert!(projects
        .get_project(&project.project_id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn new_project_keeps_only_binding_and_directory_can_be_reused_after_deletion() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let projects = StorageProjectStore::new(storage).await.unwrap();
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let request = talos_types::ProjectCreateRequest {
        node_id: None,
        name: "Project".into(),
        directory: directory.path().to_owned(),
    };
    let project = service
        .create_project(&actor, request.clone())
        .await
        .unwrap();
    let binding = projects
        .get_project(&project.project_id)
        .await
        .unwrap()
        .unwrap();
    assert!(binding.name.is_empty());
    assert!(binding.directory.as_os_str().is_empty());
    assert!(service
        .create_project(&actor, request.clone())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap();
    let replacement = service.create_project(&actor, request).await.unwrap();
    assert_ne!(replacement.project_id, project.project_id);
    assert_eq!(replacement.directory, project.directory);
}

#[tokio::test]
async fn project_record_can_be_deleted_after_its_validated_directory_is_removed() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "Removed directory".into(),
                directory: directory.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    directory.close().unwrap();
    service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap();
    assert!(service
        .access
        .get_project(&actor, &project.project_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
}

async fn remote_files() -> (
    tempfile::TempDir,
    TalosService,
    Arc<SqliteStorage>,
    Actor,
    String,
) {
    let home = tempfile::tempdir().unwrap();
    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    let catalog = talos_worker::manager::files::FileService::connect(&config)
        .await
        .unwrap();
    let manager = talos_worker::manager::Manager::new(
        Arc::new(std::sync::RwLock::new(config.clone())),
        Some(home.path().into()),
    )
    .with_execution_history(Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&config.talos_paths().sqlite_db)
            .await
            .unwrap(),
    ))
    .with_files(Some(catalog));
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        crate::test_support::with_worker_environment(
            Arc::new(TestAgentCoordinator {}),
            Arc::new(manager),
        ),
        config,
        None,
        storage.clone(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let remote = registered_node(&service, &actor, talos_types::NodeType::Managed).await;

    (home, service, storage, actor, remote)
}

#[tokio::test]
async fn remote_project_files_block_deletion_until_the_owning_manager_is_empty() {
    let (home, service, storage, mut actor, remote) = remote_files().await;
    actor.selected_computer = Some(remote.clone());
    let project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: Some(remote.clone()),
                name: "remote".into(),
                directory: home.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    // Historical embedded uploads may still reference a project now bound to a remote Worker.
    sqlx::query(
        "INSERT INTO files (file_id, owner_user_id, project_id, storage_id, object_key,
            original_filename, mime_type, size_bytes, status, metadata_json, created_at, updated_at)
         VALUES ('legacy', ?, ?, 'local', 'legacy', 'legacy.md', 'text/markdown', 1, 'ready', '{}', 1, 1)",
    )
    .bind(&actor.user_id)
    .bind(&project.project_id)
    .execute(storage.pool())
    .await
    .unwrap();
    let request = project_upload(&project.project_id);
    let scope = request.scope.clone();
    let data = Bytes::from(vec![
        b'x';
        agent_protocol::managed_files::FILE_CHUNK_BYTES + 1
    ]);
    let mut elsewhere = actor.clone();
    elsewhere.selected_computer = Some("embedded".into());
    assert!(service
        .files
        .upload(&elsewhere, request.clone(), Box::pin(stream::empty()))
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    let uploaded = service
        .files
        .upload(&actor, request, Box::pin(stream::iter([Ok(data.clone())])))
        .await
        .unwrap()
        .file;
    assert_eq!(uploaded.scope, scope);
    let page = service
        .files
        .list(
            &actor,
            talos_types::FileListRequest {
                scope: Some(scope),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.data, vec![uploaded.clone()]);
    let content = service
        .files
        .read_content(
            &actor,
            talos_types::FileReadRequest {
                file_id: uploaded.file_id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(content.bytes, data);
    assert_project_deletion(&service, &actor, &project.project_id, uploaded.file_id).await;
    let preserved: String =
        sqlx::query_scalar("SELECT project_id FROM files WHERE file_id = 'legacy'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(preserved, project.project_id);
}

#[tokio::test]
async fn session_library_and_file_operations_ignore_foreign_routes() {
    use talos_types::*;
    let (_home, service, storage, actor, remote) = remote_files().await;
    let sessions = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    let mut row = crate::test_support::test_session_record("library");
    row.user_id = actor.user_id.clone();
    row.execution_node_id = "embedded".into();
    sessions.insert_session_record(&row).await.unwrap();
    let request = talos_types::FileUploadRequest {
        filename: "note.md".into(),
        scope: talos_types::FileScope::Personal,
        tags: vec![],
        metadata: Default::default(),
    };
    let body = || -> crate::FileByteStream {
        Box::pin(stream::iter([Ok(Bytes::from_static(b"# hello"))]))
    };
    let mut selected = actor.clone();
    selected.selected_computer = Some(remote.clone());
    let foreign = service
        .files
        .upload(&selected, request.clone(), body())
        .await
        .unwrap()
        .file;
    let local = service
        .files
        .upload(&actor, request.clone(), body())
        .await
        .unwrap()
        .file;
    let personal = talos_types::FileListRequest::default();
    assert_eq!(
        service
            .files
            .list(&selected, personal.clone())
            .await
            .unwrap()
            .data,
        vec![foreign.clone()]
    );
    assert_eq!(
        service.files.list(&actor, personal).await.unwrap().data,
        vec![local.clone()]
    );
    let id = foreign.file_id.clone();
    let mut embedded = actor.clone();
    embedded.selected_computer = Some("embedded".into());
    for (target, file) in [(&embedded, &foreign), (&selected, &local)] {
        let read = FileReadRequest {
            file_id: file.file_id.clone(),
        };
        assert!(service.files.read(target, read.clone()).await.is_err());
        assert!(service.files.read_content(target, read).await.is_err());
        assert!(service
            .files
            .read_preview_range(target, &file.file_id, 0..2)
            .await
            .is_err());
    }
    assert!(service
        .files
        .update(
            &embedded,
            FileUpdateRequest {
                file_id: id.clone(),
                tags: Some(vec!["changed".into()]),
                metadata: None
            }
        )
        .await
        .is_err());
    assert!(service
        .files
        .delete(
            &embedded,
            FileDeleteRequest {
                file_id: id.clone()
            }
        )
        .await
        .is_err());
    let preview = |node_id| FilePreviewPrepareRequest {
        source: FilePreviewSource::File {
            file_id: id.clone(),
            node_id,
        },
    };
    assert!(service
        .prepare_file_preview(&embedded, preview(None))
        .await
        .is_err());
    assert!(service
        .prepare_file_preview(&embedded, preview(Some(remote.clone())))
        .await
        .is_err());
    let grant = service
        .prepare_file_preview(&actor, preview(Some(remote)))
        .await
        .unwrap();
    let part = service
        .read_file_preview(
            &embedded,
            FilePreviewReadRequest {
                preview_id: grant.preview_id,
                resource_path: grant.entry_path,
                offset: 2,
                limit: 3,
            },
        )
        .await
        .unwrap();
    assert_eq!(part.data.as_ref(), b"hel");
    assert_eq!(
        service
            .files
            .read(&selected, FileReadRequest { file_id: id })
            .await
            .unwrap()
            .file,
        foreign
    );
    let page = |cursor| talos_types::FileListRequest {
        session_id: Some("library".into()),
        limit: Some(1),
        cursor,
        ..Default::default()
    };
    assert!(service
        .files
        .list(&selected, page(None))
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    let first = service.files.list(&actor, page(None)).await.unwrap();
    assert!(
        first.data.is_empty(),
        "Unreferenced uploads are outside the session library"
    );
    assert!(first.next_cursor.is_none());
}

#[tokio::test]
async fn project_retry_recovers_lost_receipt_and_fences_only_interrupted_imports() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _, worker) = test_application_with_worker_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
        None,
    )
    .await;
    let projects = StorageProjectStore::new(storage).await.unwrap();
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let interrupted = "00000000-0001-7000-8000-000000000000";
    let committed = "00000000-0002-7000-8000-000000000000";
    let in_flight = uuid::Uuid::now_v7().to_string();
    for id in [interrupted, committed, &in_flight] {
        projects
            .reserve_project(id, &actor.user_id, "embedded")
            .await
            .unwrap();
    }
    let mut receipt = agent_protocol::ProjectDetails {
        project_id: committed.into(),
        name: "Recovered".into(),
        directory: directory
            .path()
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .into(),
        created_at: 1,
        updated_at: 1,
    };
    worker
        .import_project(&actor.user_id, receipt.clone())
        .await
        .unwrap();
    let recovered = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: receipt.name.clone(),
                directory: directory.path().into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(recovered.project_id, committed);
    assert!(
        !projects
            .get_project(committed)
            .await
            .unwrap()
            .unwrap()
            .pending
    );
    assert!(projects.get_project(interrupted).await.unwrap().is_none());
    assert!(
        projects
            .get_project(&in_flight)
            .await
            .unwrap()
            .unwrap()
            .pending
    );
    receipt.project_id = interrupted.into();
    receipt.directory = directory.path().join("late").to_str().unwrap().into();
    assert!(worker
        .import_project(&actor.user_id, receipt.clone())
        .await
        .is_err());
    receipt.project_id = in_flight;
    worker
        .import_project(&actor.user_id, receipt)
        .await
        .unwrap();
}

#[tokio::test]
async fn interrupted_removal_stays_visible_until_explicit_retry() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _, worker) = test_application_with_worker_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
        None,
    )
    .await;
    let projects = StorageProjectStore::new(storage.clone()).await.unwrap();
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "Retained".into(),
                directory: directory.path().into(),
            },
        )
        .await
        .unwrap();
    let id = &project.project_id;
    let list = || service.list_projects(&actor, talos_types::ProjectListRequest { node_id: None });

    // Simulate a crash between reserving the deletion and dispatch.
    projects.begin_retirement(id).await.unwrap();
    let before = list().await.unwrap();
    assert_eq!(before[0].name, project.name);
    assert_eq!(
        before[0].status.state,
        talos_types::ProjectStatusState::Missing
    );
    assert!(worker.read_project(&actor.user_id, id).await.is_ok());
    assert!(service
        .files
        .upload(&actor, project_upload(id), Box::pin(stream::empty()))
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));

    // Lose the local commit after a successful Worker response.
    sqlx::query(
        "CREATE TRIGGER interrupt_delete BEFORE DELETE ON projects
        BEGIN SELECT RAISE(ABORT,'interrupted'); END",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    assert!(service.delete_project(&actor, id).await.is_err());
    assert!(worker
        .read_project(&actor.user_id, id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    sqlx::query("DROP TRIGGER interrupt_delete")
        .execute(storage.pool())
        .await
        .unwrap();
    let after = list().await.unwrap();
    assert_eq!(after[0].project_id, *id);
    assert_eq!(
        after[0].status.state,
        talos_types::ProjectStatusState::Missing
    );
    assert!(after[0].directory.as_os_str().is_empty());
    assert!(projects.get_project(id).await.unwrap().unwrap().retiring);
    service.delete_project(&actor, id).await.unwrap();
    assert!(list().await.unwrap().is_empty());

    // A missing Worker row also needs explicit confirmation via delete.
    let stale = projects
        .create_project_for_owner("Stale", directory.path(), &actor.user_id)
        .await
        .unwrap();
    assert_eq!(list().await.unwrap()[0].project_id, stale.project_id);
    service
        .delete_project(&actor, &stale.project_id)
        .await
        .unwrap();
    assert!(list().await.unwrap().is_empty());
}
