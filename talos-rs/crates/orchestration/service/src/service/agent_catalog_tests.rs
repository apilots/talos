//! Catalog reads require live definitions from each authorized Computer.
use super::*;
use talos_store::agent::SqliteAgentStore;
use talos_types::{
    AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentListRequest, AgentProviderKind, AgentRef,
    GetNodeRequest, RuntimePolicy,
};

#[test]
fn cursor_compares_the_local_alias_with_remote_computers() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let agent = |node: &str| talos_types::AgentSummary {
        agent_ref: AgentRef {
            node_id: node.into(),
            agent_id: "same".into(),
        },
        activity: None,
        conversation_session_id: None,
        name: "Writer".into(),
        enabled: true,
        provider_kind: AgentProviderKind::Kernel,
        definition_revision: 1,
        system: false,
        metadata: None,
        available: true,
    };
    let local = agent_catalog::public_node_id(talos_types::LOCAL_COMPUTER_ID, Some("z-local"));
    let page = agent_catalog::catalog_page(
        vec![
            (10, agent(local)),
            (10, agent("remote")),
            (9, agent("older")),
        ],
        2,
    )
    .unwrap();
    assert_eq!(page.data, vec![agent("remote"), agent("z-local")]);
    let cursor = URL_SAFE_NO_PAD.decode(page.next_cursor.unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&cursor).unwrap(),
        serde_json::json!({"node_id":"z-local","last_activity":10,"agent_id":"same"})
    );
}

#[tokio::test]
async fn list_agents_rejects_foreign_node_and_preserves_cursor_pagination() {
    let (_home, runtime, _, mut service, storage) = catalog_runtime().await;
    let catalog = Arc::new(SqliteAgentStore::new(storage.clone()));
    let nodes = crate::NodeAccess::local(
        Arc::new(talos_store::node::SqliteNodeStore::new(&storage)),
        Default::default(),
    );
    service.nodes = nodes.clone();
    service = service.with_agent_management(catalog);
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };

    let providers = service
        .list_agent_providers(
            &actor,
            GetNodeRequest {
                node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            },
        )
        .await
        .unwrap();
    assert!(providers.data.iter().any(|provider| {
        provider.provider_kind == AgentProviderKind::Kernel && provider.available
    }));
    let remote_providers = service
        .list_agent_providers(
            &actor,
            GetNodeRequest {
                node_id: "foreign-node".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(remote_providers.is_code(talos_error::ErrorCode::ResourceNotFound));

    let direct_execution = service
        .workspace_info(
            &actor,
            talos_types::WorkspaceInfoRequest {
                node_id: Some("foreign-node".into()),
            },
        )
        .await
        .unwrap_err();
    assert!(direct_execution.is_code(talos_error::ErrorCode::ResourceNotFound));

    let alpha = service
        .create_agent(
            &actor,
            talos_types::AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "alpha".into(),
                },
                name: "Alpha".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: avatar.clone(),
                model_selection: None,
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let beta = service
        .create_agent(
            &actor,
            talos_types::AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "beta".into(),
                },
                name: "Beta".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar,
                model_selection: None,
            },
        )
        .await
        .unwrap();

    // Update alpha's metadata timestamp to make sure updated_at drives ordering ahead of created_at.
    sqlx::query("UPDATE agents SET updated_at = ? WHERE agent_id = ?")
        .bind(
            beta.summary
                .metadata
                .as_ref()
                .map(|m| m.updated_at + 100)
                .unwrap_or(100),
        )
        .bind("alpha")
        .execute(storage.pool())
        .await
        .unwrap();
    let alpha_refreshed = service
        .read_agent(
            &actor,
            talos_types::AgentReadRequest {
                agent_ref: alpha.summary.agent_ref.clone(),
            },
        )
        .await
        .unwrap();

    let first_page = service
        .list_agents(
            &actor,
            AgentListRequest {
                agent_id: None,
                node_id: None,
                query: None,
                cursor: None,
                limit: Some(1),
            },
        )
        .await
        .unwrap();
    assert_eq!(first_page.data, vec![alpha_refreshed.summary]);
    let second_page = service
        .list_agents(
            &actor,
            AgentListRequest {
                agent_id: None,
                node_id: None,
                query: None,
                cursor: first_page.next_cursor,
                limit: Some(1),
            },
        )
        .await
        .unwrap();
    assert_eq!(second_page.data, vec![beta.summary]);
    assert!(second_page.next_cursor.is_none());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn selected_computer_scopes_list_agents_and_read_agent() {
    let (_home, runtime, _, mut service, storage) = catalog_runtime().await;
    let catalog = Arc::new(SqliteAgentStore::new(storage.clone()));
    let nodes = crate::NodeAccess::local(
        Arc::new(talos_store::node::SqliteNodeStore::new(&storage)),
        Default::default(),
    );
    service.nodes = nodes.clone();
    service = service.with_agent_management(catalog);
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };

    let agent_a = service
        .create_agent(
            &actor,
            talos_types::AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "alpha".into(),
                },
                name: "Alpha".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar,
                model_selection: None,
            },
        )
        .await
        .unwrap()
        .summary;

    let mut scoped_local = actor.clone();
    scoped_local.selected_computer = Some(talos_types::LOCAL_COMPUTER_ID.into());

    let scoped_list = service
        .list_agents(
            &scoped_local,
            AgentListRequest {
                agent_id: None,
                node_id: None,
                query: None,
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert_eq!(scoped_list.data, vec![agent_a.clone()]);

    let mismatched_list = service
        .list_agents(
            &scoped_local,
            AgentListRequest {
                agent_id: None,
                node_id: Some("other-computer".into()),
                query: None,
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert!(mismatched_list.data.is_empty());
    assert!(mismatched_list.next_cursor.is_none());

    let read_allowed = service
        .read_agent(
            &scoped_local,
            talos_types::AgentReadRequest {
                agent_ref: agent_a.agent_ref.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(read_allowed.summary, agent_a);

    let read_denied = service
        .read_agent(
            &scoped_local,
            talos_types::AgentReadRequest {
                agent_ref: AgentRef {
                    node_id: "other-computer".into(),
                    agent_id: "alpha".into(),
                },
            },
        )
        .await
        .unwrap_err();
    assert!(read_denied.is_code(talos_error::ErrorCode::ResourceNotFound));

    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn agent_avatar_create_and_update_use_the_definition_runtime() {
    use talos_types::{AgentCreateRequest, AgentUpdateRequest, FileScope, FileUploadRequest};
    let (_home, runtime, files, service, storage) = catalog_runtime().await;
    let service = service.with_agent_management(Arc::new(SqliteAgentStore::new(storage)));
    let actor = Actor::regular("member-user");
    let image = || FileUploadRequest {
        filename: "avatar.png".into(),
        scope: FileScope::Personal,
        tags: vec![],
        metadata: Default::default(),
    };
    let body = || -> crate::FileByteStream {
        Box::pin(stream::iter([Ok(Bytes::from_static(
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
        ))]))
    };
    let local_file = service
        .files
        .upload(&actor, image(), body())
        .await
        .unwrap()
        .file;
    let _uploaded_file = files.upload(&actor, image(), body()).await.unwrap().file;
    let id = "reviewer";
    {
        let node_id = talos_types::LOCAL_COMPUTER_ID.to_string();
        let local_avatar = AgentAvatar::Image {
            file_id: local_file.file_id.clone(),
        };
        let missing_avatar = AgentAvatar::Image {
            file_id: uuid::Uuid::new_v4().to_string(),
        };
        let mut create = AgentCreateRequest {
            agent_ref: AgentRef {
                node_id,
                agent_id: id.into(),
            },
            name: id.into(),
            enabled: true,
            description: String::new(),
            provider_kind: AgentProviderKind::Kernel,
            avatar: missing_avatar.clone(),
            model_selection: None,
        };
        assert!(service
            .create_agent(&actor, create.clone())
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ResourceNotFound));
        create.avatar = local_avatar.clone();
        let created = service.create_agent(&actor, create).await.unwrap();
        let metadata = created.summary.metadata.unwrap();
        assert_eq!(metadata.avatar, local_avatar);
        let mut update = AgentUpdateRequest {
            agent_ref: created.summary.agent_ref,
            expected_definition_revision: created.definition.definition_revision,
            expected_metadata_revision: Some(metadata.metadata_revision),
            name: format!("{id} updated"),
            enabled: true,
            description: String::new(),
            avatar: missing_avatar,
            model_selection: None,
        };
        assert!(service
            .update_agent(&actor, update.clone())
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ResourceNotFound));
        update.avatar = local_avatar.clone();
        let updated = service.update_agent(&actor, update).await.unwrap();
        assert_eq!(updated.summary.metadata.unwrap().avatar, local_avatar);
    }
    runtime.shutdown().await.unwrap();
}

async fn catalog_runtime() -> (
    tempfile::TempDir,
    crate::runtime::ExecutionRuntime,
    Arc<crate::manager::files::FileService>,
    TalosService,
    Arc<SqliteStorage>,
) {
    catalog_runtime_with(false).await
}

async fn catalog_runtime_with(
    separate_embedded_files: bool,
) -> (
    tempfile::TempDir,
    crate::runtime::ExecutionRuntime,
    Arc<crate::manager::files::FileService>,
    TalosService,
    Arc<SqliteStorage>,
) {
    use crate::manager::files::{FileService, InvocationFiles};
    use crate::runtime::{ExecutionRuntime, SessionResources};

    let home = tempfile::tempdir().unwrap();
    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.apply_derived_paths();
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();
    let files = FileService::connect(&config).await.unwrap();
    let runtime = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: files.clone(),
            tool_image_store: InvocationFiles::for_execution(files.clone()),
            session_owner: None,
        },
    )
    .await
    .unwrap()
    .with_files(files.clone())
    .unwrap();
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (coordinator, environment) = if separate_embedded_files {
        (
            crate::test_support::with_local_environment(
                Arc::new(TestAgentCoordinator {}),
                runtime.environment(),
            ),
            None,
        )
    } else {
        (
            Arc::new(TestAgentCoordinator {}) as Arc<dyn AgentCoordinator>,
            Some(runtime.environment()),
        )
    };
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        coordinator,
        config,
        environment,
        storage.clone(),
    )
    .await;
    {
        use talos_store::node::NodeStore;
        talos_store::node::SqliteNodeStore::new(&storage)
            .upsert_local(talos_types::NodeStatus::Enabled, 1)
            .await
            .unwrap();
    }
    (home, runtime, files, service, storage)
}

#[tokio::test]
async fn regular_user_can_manage_agents_on_managed_local_server() {
    use talos_store::node::NodeStore;
    use talos_types::{
        AgentCreateRequest, AgentDeleteRequest, AgentReadRequest, AgentUpdateRequest, NodeStatus,
    };

    let (_home, runtime, _, mut service, storage) = catalog_runtime_with(false).await;
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    node_store
        .upsert_local(NodeStatus::Enabled, 1)
        .await
        .unwrap();
    service.nodes = crate::NodeAccess::local(node_store, Default::default());
    service = service
        .with_runtime_policy(RuntimePolicy::SharedServer)
        .with_agent_management(Arc::new(SqliteAgentStore::new(storage.clone())));

    let user = Actor::regular("user-1").with_access_token("user-1");
    let target = AgentRef {
        node_id: talos_types::LOCAL_COMPUTER_ID.into(),
        agent_id: "helper".into(),
    };
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };
    let created = service
        .create_agent(
            &user,
            AgentCreateRequest {
                agent_ref: target.clone(),
                name: "Helper".into(),
                enabled: true,
                description: "Server agent".into(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: avatar.clone(),
                model_selection: None,
            },
        )
        .await
        .unwrap();

    let listed = service
        .list_agents(
            &user,
            AgentListRequest {
                agent_id: None,
                node_id: Some(talos_types::LOCAL_COMPUTER_ID.into()),
                query: None,
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert_eq!(listed.data, vec![created.summary.clone()]);

    let read = service
        .read_agent(
            &user,
            AgentReadRequest {
                agent_ref: target.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(read, created);

    let updated = service
        .update_agent(
            &user,
            AgentUpdateRequest {
                agent_ref: target.clone(),
                expected_definition_revision: created.definition.definition_revision,
                expected_metadata_revision: created
                    .summary
                    .metadata
                    .as_ref()
                    .map(|m| m.metadata_revision),
                name: "Helper Updated".into(),
                enabled: true,
                description: "Updated".into(),
                avatar,
                model_selection: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.summary.name, "Helper Updated");
    let row_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE agent_id='helper' AND pending=0")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(row_count, 1);

    // Unauthenticated actors remain rejected.
    let unauthenticated = Actor::regular("");
    assert!(service
        .read_agent(
            &unauthenticated,
            AgentReadRequest {
                agent_ref: target.clone(),
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Unauthenticated));

    service
        .delete_agent(
            &user,
            AgentDeleteRequest {
                agent_ref: target,
                expected_definition_revision: updated.definition.definition_revision,
            },
        )
        .await
        .unwrap();

    runtime.shutdown().await.unwrap();
}
