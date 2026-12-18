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
            talos_types::FileUploadRequest {
                filename: "image.png".to_string(),
                scope: talos_types::FileScope::Project {
                    project_id: project.project_id.clone(),
                },
                tags: Vec::new(),
                metadata: BTreeMap::new(),
            },
            Box::pin(stream::iter([Ok(Bytes::from_static(
                b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
            ))])),
        )
        .await
        .unwrap();

    let conflict = service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap_err();
    assert!(conflict.is_code(talos_error::ErrorCode::Conflict));

    service
        .files
        .delete(
            &actor,
            talos_types::FileDeleteRequest {
                file_id: uploaded.file.file_id,
            },
        )
        .await
        .unwrap();
    service
        .delete_project(&actor, &project.project_id)
        .await
        .unwrap();
}

async fn registered_node(service: &TalosService, actor: &Actor) -> String {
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
                node_type: talos_types::NodeType::Managed,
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
async fn offline_project_keeps_metadata_until_worker_confirms_no_files() {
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
    let remote = registered_node(&service, &actor).await;
    for node in ["embedded", remote.as_str()] {
        // Ownership is registered, while no execution transport or directory is available.
        let project = projects
            .create_project_on_node(
                "Retained project",
                &directory.path().join(node),
                &actor.user_id,
                node,
            )
            .await
            .unwrap();
        let other = Actor::regular("other-user");
        assert!(service
            .delete_project(&other, &project.project_id)
            .await
            .is_err());
        let info = service
            .get_project(&actor, &project.project_id)
            .await
            .unwrap();
        assert_eq!(info.directory, project.directory);
        let listed = service
            .list_projects(
                &actor,
                talos_types::ProjectListRequest {
                    node_id: Some(node.into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(listed, vec![info]);
        if node != "embedded" {
            assert!(service
                .delete_project(&actor, &project.project_id)
                .await
                .unwrap_err()
                .is_code(talos_error::ErrorCode::ServiceUnavailable));
            assert!(projects
                .get_project(&project.project_id)
                .await
                .unwrap()
                .is_some());
            continue;
        }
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
    Arc<crate::FileService>,
    Actor,
    String,
) {
    let home = tempfile::tempdir().unwrap();
    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    let catalog = crate::FileService::open_standalone(&config).await.unwrap();
    let manager = talos_worker::manager::Manager::new(
        Arc::new(std::sync::RwLock::new(config.clone())),
        Some(home.path().into()),
    )
    .with_files(Some(catalog.clone()));
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        config,
        Some(Arc::new(manager)),
        storage.clone(),
    )
    .await;
    let routes = Arc::new(talos_store::file::FileRoutes::new(&storage));
    let service = service.with_file_routes(routes.clone());
    let actor = Actor::regular("member-user");
    let remote = registered_node(&service, &actor).await;

    (home, service, storage, catalog, actor, remote)
}

#[tokio::test]
async fn remote_project_files_block_deletion_until_the_owning_manager_is_empty() {
    let (home, service, storage, _, actor, remote) = remote_files().await;
    let routes = talos_store::file::FileRoutes::new(&storage);
    let projects = StorageProjectStore::new(storage).await.unwrap();
    let project = projects
        .create_project_on_node("remote", home.path(), &actor.user_id, &remote)
        .await
        .unwrap();
    let scope = talos_types::FileScope::Project {
        project_id: project.project_id.clone(),
    };
    let data = Bytes::from(vec![
        b'x';
        agent_protocol::managed_files::FILE_CHUNK_BYTES + 1
    ]);
    let request = talos_types::FileUploadRequest {
        filename: "report.md".into(),
        scope: scope.clone(),
        tags: vec![],
        metadata: Default::default(),
    };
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
    assert_eq!(
        routes
            .owner(&actor.user_id, &uploaded.file_id)
            .await
            .unwrap(),
        Some(remote)
    );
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
async fn session_library_merges_only_referenced_files_across_managers_before_paging() {
    let (home, service, storage, catalog, actor, remote) = remote_files().await;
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
    let scope = agent_protocol::TurnFileScope {
        owner_user_id: actor.user_id.clone(),
        project_id: None,
    };
    for (source, target) in [("embedded", &foreign), (remote.as_str(), &local)] {
        let ids = std::slice::from_ref(&target.file_id);
        let items = service
            .files
            .read_attachments_from(source, &scope, ids)
            .await
            .unwrap();
        assert_eq!(items[0].bytes, Bytes::from_static(b"# hello"));
        assert!(service
            .files
            .read_attachments_from(
                source,
                &agent_protocol::TurnFileScope {
                    owner_user_id: "other".into(),
                    project_id: None,
                },
                ids
            )
            .await
            .is_err());
    }
    let history = talos_agent_store::WorkerExecutionStore::open(&home.path().join("empty.sqlite"))
        .await
        .unwrap();
    service
        .files
        .local
        .as_ref()
        .unwrap()
        .set_history(Arc::new(history));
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
    assert_eq!(
        service
            .files
            .read(
                &selected,
                talos_types::FileReadRequest {
                    file_id: local.file_id.clone()
                }
            )
            .await
            .unwrap()
            .file,
        local
    );
    catalog.upload(&actor, request, body()).await.unwrap();
    assert_eq!(
        talos_store::file::FileRoutes::new(&storage)
            .owner(&actor.user_id, &foreign.file_id)
            .await
            .unwrap(),
        Some(remote)
    );
    let payload = serde_json::json!({"type":"messageBlockCompleted","data":{"block":{"content":{"type":"userContent","data":[{"fileId":foreign.file_id},{"fileId":local.file_id}]}}}});
    sqlx::query("INSERT INTO agent_events(session_id,turn_id,sequence,occurred_at,persisted_at,payload_json) VALUES ('library','turn',1,1,1,?)")
        .bind(payload.to_string()).execute(storage.pool()).await.unwrap();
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
    assert!(first.next_cursor.is_some());
    let second = service
        .files
        .list(&actor, page(first.next_cursor))
        .await
        .unwrap();
    assert!(second.next_cursor.is_none());
    let mut expected = [foreign, local];
    expected.sort_by(|a, b| (b.created_at, &b.file_id).cmp(&(a.created_at, &a.file_id)));
    assert_eq!(first.data, expected[..1]);
    assert_eq!(second.data, expected[1..]);
}
