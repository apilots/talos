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

pub(super) async fn registered_node(service: &TalosService, actor: &Actor) -> String {
    service
        .nodes
        .seed_remote_node_for_test(actor, "Offline Worker", false)
        .await
        .unwrap()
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
    let projects = SqliteProjectStore::new(storage).await.unwrap();
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let remote = registered_node(&service, &actor).await;
    let project = projects
        .create_project_on_node(
            "Retained project",
            directory.path(),
            &actor.user_id,
            &remote,
        )
        .await
        .unwrap();
    let denied = talos_error::ErrorCode::PermissionDenied;
    assert!(service
        .get_project(&actor, &project.project_id)
        .await
        .unwrap_err()
        .is_code(denied));
    assert!(service
        .list_projects(
            &actor,
            talos_types::ProjectListRequest {
                node_id: Some(remote)
            }
        )
        .await
        .unwrap_err()
        .is_code(denied));
    assert!(service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap_err()
        .is_code(denied));
    let retained = projects
        .get_project(&project.project_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retained.execution_node_id, project.execution_node_id);
    assert_eq!(retained.user_id, project.user_id);
    assert_eq!(retained.name, project.name);
    assert_eq!(retained.directory, project.directory);
}

#[tokio::test]
async fn embedded_project_details_are_persisted_in_project_store() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let projects = SqliteProjectStore::new(storage).await.unwrap();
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
    assert_eq!(binding.name, "Original");
    assert_eq!(binding.directory, directory.path().canonicalize().unwrap());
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
        projects
            .get_project(&project.project_id)
            .await
            .unwrap()
            .unwrap()
            .name,
        "Updated"
    );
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
async fn project_stores_full_details_and_directory_can_be_reused_after_deletion() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let projects = SqliteProjectStore::new(storage).await.unwrap();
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
    assert_eq!(binding.name, "Project");
    assert_eq!(binding.directory, project.directory);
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

async fn embedded_files_fixture() -> (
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
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        config,
        None,
        storage.clone(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let remote = registered_node(&service, &actor).await;

    (home, service, storage, actor, remote)
}

#[tokio::test]
async fn remote_project_files_and_local_files_enforce_project_isolation() {
    let (home, service, _storage, actor, remote) = embedded_files_fixture().await;
    let project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "local".into(),
                directory: home.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    let request = project_upload(&project.project_id);
    let scope = request.scope.clone();
    let data = Bytes::from(vec![
        b'x';
        agent_protocol::managed_files::FILE_CHUNK_BYTES + 1
    ]);
    let mut elsewhere = actor.clone();
    elsewhere.selected_computer = Some(remote);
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
    assert!(service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    service
        .files
        .delete(
            &actor,
            talos_types::FileDeleteRequest {
                file_id: uploaded.file_id,
            },
        )
        .await
        .unwrap();
    service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn session_library_and_file_operations_ignore_foreign_routes() {
    use talos_types::*;
    let (_home, service, storage, actor, remote) = embedded_files_fixture().await;
    let sessions = SqliteSessionStore::new(storage.clone()).await.unwrap();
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
    assert!(service
        .files
        .upload(&selected, request.clone(), body())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    let local = service
        .files
        .upload(&actor, request, body())
        .await
        .unwrap()
        .file;
    let personal = talos_types::FileListRequest::default();
    assert!(service
        .files
        .list(&selected, personal.clone())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    assert_eq!(
        service.files.list(&actor, personal).await.unwrap().data,
        vec![local.clone()]
    );
    let id = local.file_id.clone();
    let mut embedded = actor.clone();
    embedded.selected_computer = Some("embedded".into());
    let read = FileReadRequest {
        file_id: id.clone(),
    };
    assert!(service.files.read(&selected, read.clone()).await.is_err());
    assert!(service
        .files
        .read_content(&selected, read.clone())
        .await
        .is_err());
    assert!(service
        .files
        .read_preview_range(&selected, &id, 0..2)
        .await
        .is_err());
    assert!(service
        .files
        .update(
            &selected,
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
            &selected,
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
        .prepare_file_preview(&selected, preview(None))
        .await
        .is_err());
    assert!(service
        .prepare_file_preview(&embedded, preview(Some(remote)))
        .await
        .is_err());
    let grant = service
        .prepare_file_preview(&embedded, preview(None))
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
        service.files.read(&embedded, read).await.unwrap().file,
        local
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
async fn project_delete_is_blocked_by_registered_session_until_removed() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, store) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let projects = SqliteProjectStore::new(storage).await.unwrap();
    let actor = Actor::regular("member-user");
    let directory = tempfile::tempdir().unwrap();
    let project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "Bound".into(),
                directory: directory.path().into(),
            },
        )
        .await
        .unwrap();
    let mut session = crate::test_support::test_session_record("bound-session");
    session.user_id = actor.user_id.clone();
    session.project_id = Some(project.project_id.clone());
    store.insert_session_record(&session).await.unwrap();

    assert!(service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        service
            .get_project(&actor, &project.project_id)
            .await
            .unwrap()
            .session_count,
        1
    );

    assert!(service.delete_session(&actor, &session.id).await.unwrap());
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
async fn project_patch_and_delete_enforce_owner_isolation() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let owner = Actor::regular("owner-user");
    let other = Actor::regular("other-user");
    let directory = tempfile::tempdir().unwrap();
    let project = service
        .create_project(
            &owner,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "Private".into(),
                directory: directory.path().into(),
            },
        )
        .await
        .unwrap();

    assert!(service
        .get_project(&other, &project.project_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(service
        .patch_project(
            &other,
            &project.project_id,
            talos_types::ProjectPatch {
                name: Some("Hijacked".into()),
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(service
        .delete_project(&other, &project.project_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));

    assert_eq!(
        service
            .get_project(&owner, &project.project_id)
            .await
            .unwrap()
            .name,
        "Private"
    );
    service
        .delete_project(&owner, &project.project_id)
        .await
        .unwrap();
}
