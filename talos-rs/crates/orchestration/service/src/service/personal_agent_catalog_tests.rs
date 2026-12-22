//! Catalog reads require live definitions from each authorized Computer.
use super::*;
use agent_protocol::{Deployment, NodeAuth, RegisterParams};
use talos_store::personal_agent::StorageAgentMetadataStore;
use talos_types::{
    AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentDefinitionInfo, AgentListRequest,
    AgentProviderKind, AgentRef, CreateNodeRequest, GetNodeRequest, NodeType,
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
    let local = personal_agent_catalog::public_node_id("embedded", Some("z-local"));
    let page = personal_agent_catalog::catalog_page(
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
async fn offline_catalog_source_blocks_global_reads_but_not_another_computer() {
    let (_home, worker, _, mut service, storage) = catalog_worker().await;
    let catalog = Arc::new(StorageAgentMetadataStore::new(storage.clone()));
    let nodes = crate::AgentNodeService::new(Arc::new(
        talos_store::node::DatabaseAgentNodeStore::new(&storage),
    ));
    service.nodes = nodes.clone().into();
    service = service.with_agent_management(catalog.clone());
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };
    let mut expected_online = None;
    for online in [true, false] {
        let created = nodes
            .create_node(
                &actor,
                CreateNodeRequest {
                    display_name: if online { "Online" } else { "Offline" }.into(),
                    endpoint: None,
                    owner_user_id: None,
                    credential_expires_at: chrono::Utc::now().timestamp() + 3600,
                },
            )
            .await
            .unwrap();
        let node_id = created.node.node_id;
        let personal = AgentDefinitionInfo {
            conversation_session_id: None,
            agent_id: "reviewer".into(),
            name: format!("Reviewer {online}"),
            enabled: true,
            description: String::new(),
            provider_kind: AgentProviderKind::Kernel,
            provider_available: true,
            definition_revision: 1,
            system: false,
        };
        let mut system = personal.clone();
        system.agent_id = "talos".into();
        system.system = true;
        let mut external = personal.clone();
        external.agent_id = "external".into();
        external.name = format!("External {online}");
        external.provider_kind = AgentProviderKind::Codex;
        external.provider_available = false;
        let external_observation = agent_protocol::AgentDefinitionObservation::from(&external);
        let observations = [
            agent_protocol::AgentDefinitionObservation::from(&personal),
            agent_protocol::AgentDefinitionObservation::from(&system),
            external_observation.clone(),
        ];
        catalog.observe(&node_id, &observations).await.unwrap();
        if online {
            let auth = NodeAuth {
                node_id: node_id.clone(),
                token: created.credential.token,
            };
            let principal = nodes.authenticate_registration(&auth).await.unwrap();
            let registration = nodes
                .register(
                    &principal,
                    RegisterParams {
                        node_type: NodeType::Personal,
                        deployments: vec![Deployment {
                            agent_id: "reviewer".into(),
                        }],
                        system_info: None,
                    },
                )
                .await
                .unwrap();
            nodes
                .mark_registration_published(
                    &NodeAuth {
                        node_id: node_id.clone(),
                        token: registration.lease_token,
                    },
                    Arc::new(|| Box::pin(async {})),
                    Arc::new(|_| Box::pin(async { Ok(()) })),
                )
                .await
                .unwrap();
            expected_online = Some(node_id);
        }
    }
    let online_node = expected_online.unwrap();
    for node_id in ["embedded", online_node.as_str()] {
        let providers = service
            .list_agent_providers(
                &actor,
                GetNodeRequest {
                    node_id: node_id.into(),
                },
            )
            .await
            .unwrap();
        assert!(providers.data.iter().any(|provider| {
            provider.provider_kind == AgentProviderKind::Kernel && provider.available
        }));
    }

    let other = Actor::regular("user-2").with_access_token("user-2");
    let other_account = service
        .list_agent_providers(
            &other,
            GetNodeRequest {
                node_id: online_node.clone(),
            },
        )
        .await
        .unwrap_err();
    assert!(other_account.is_code(talos_error::ErrorCode::ResourceNotFound));
    let direct_execution = service
        .workspace_info(
            &actor,
            talos_types::WorkspaceInfoRequest {
                node_id: Some(online_node.clone()),
            },
        )
        .await
        .unwrap_err();
    assert!(direct_execution.is_code(talos_error::ErrorCode::PermissionDenied));
    let request = AgentListRequest {
        agent_id: None,
        node_id: None,
        query: None,
        cursor: None,
        limit: Some(1),
    };
    let error = service
        .list_agents(&actor, request.clone())
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    let created = service
        .create_agent(
            &actor,
            talos_types::AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: online_node.clone(),
                    agent_id: "writer".into(),
                },
                name: "Live Writer".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar,
                model_selection: None,
            },
        )
        .await
        .unwrap();
    let selected = service
        .list_agents(
            &actor,
            AgentListRequest {
                node_id: Some(online_node),
                ..request
            },
        )
        .await
        .unwrap();
    assert_eq!(selected.data, vec![created.summary]);
    assert!(selected.next_cursor.is_none());
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn selected_computer_scopes_list_agents_and_read_agent() {
    let (_home, worker, _, mut service, storage) = catalog_worker().await;
    let catalog = Arc::new(StorageAgentMetadataStore::new(storage.clone()));
    let nodes = crate::AgentNodeService::new(Arc::new(
        talos_store::node::DatabaseAgentNodeStore::new(&storage),
    ));
    service.nodes = nodes.clone().into();
    service = service.with_agent_management(catalog);
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };

    let mut created_nodes = Vec::new();
    for (display_name, agent_id, agent_name) in [
        ("Computer A", "alpha", "Alpha"),
        ("Computer B", "beta", "Beta"),
    ] {
        let created = nodes
            .create_node(
                &actor,
                CreateNodeRequest {
                    display_name: display_name.into(),
                    endpoint: None,
                    owner_user_id: None,
                    credential_expires_at: chrono::Utc::now().timestamp() + 3600,
                },
            )
            .await
            .unwrap();
        let node_id = created.node.node_id;
        let auth = NodeAuth {
            node_id: node_id.clone(),
            token: created.credential.token,
        };
        let principal = nodes.authenticate_registration(&auth).await.unwrap();
        let registration = nodes
            .register(
                &principal,
                RegisterParams {
                    node_type: NodeType::Personal,
                    deployments: vec![Deployment {
                        agent_id: "talos".into(),
                    }],
                    system_info: None,
                },
            )
            .await
            .unwrap();
        nodes
            .mark_registration_published(
                &NodeAuth {
                    node_id: node_id.clone(),
                    token: registration.lease_token,
                },
                Arc::new(|| Box::pin(async {})),
                Arc::new(|_| Box::pin(async { Ok(()) })),
            )
            .await
            .unwrap();
        let agent = service
            .create_agent(
                &actor,
                talos_types::AgentCreateRequest {
                    agent_ref: AgentRef {
                        node_id: node_id.clone(),
                        agent_id: agent_id.into(),
                    },
                    name: agent_name.into(),
                    enabled: true,
                    description: String::new(),
                    provider_kind: AgentProviderKind::Kernel,
                    avatar: avatar.clone(),
                    model_selection: None,
                },
            )
            .await
            .unwrap();
        created_nodes.push((node_id, agent.summary));
    }

    let (node_a, agent_a) = &created_nodes[0];
    let (node_b, agent_b) = &created_nodes[1];

    let all = service
        .list_agents(
            &actor,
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
    assert_eq!(all.data.len(), 2);

    let mut scoped_a = actor.clone();
    scoped_a.selected_computer = Some(node_a.clone());

    let scoped_list = service
        .list_agents(
            &scoped_a,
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

    let matching_list = service
        .list_agents(
            &scoped_a,
            AgentListRequest {
                agent_id: None,
                node_id: Some(node_a.clone()),
                query: None,
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert_eq!(matching_list.data, vec![agent_a.clone()]);

    let mismatched_list = service
        .list_agents(
            &scoped_a,
            AgentListRequest {
                agent_id: None,
                node_id: Some(node_b.clone()),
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
            &scoped_a,
            talos_types::AgentReadRequest {
                agent_ref: agent_a.agent_ref.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(read_allowed.summary, *agent_a);

    let read_denied = service
        .read_agent(
            &scoped_a,
            talos_types::AgentReadRequest {
                agent_ref: agent_b.agent_ref.clone(),
            },
        )
        .await
        .unwrap_err();
    assert!(read_denied.is_code(talos_error::ErrorCode::ResourceNotFound));

    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn agent_avatar_create_and_update_use_the_definition_worker() {
    use talos_types::{AgentCreateRequest, AgentUpdateRequest, FileScope, FileUploadRequest};
    let (_home, worker, files, service, storage) = catalog_worker().await;
    let service = service.with_agent_management(Arc::new(StorageAgentMetadataStore::new(storage)));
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
    let embedded = service
        .files
        .upload(&actor, image(), body())
        .await
        .unwrap()
        .file;
    let remote = files.upload(&actor, image(), body()).await.unwrap().file;
    for (kind, id) in [
        (NodeType::Personal, "designer"),
        (NodeType::Managed, "reviewer"),
    ] {
        let node_id = super::project_lifecycle_tests::registered_node(&service, &actor, kind).await;
        let local_avatar = AgentAvatar::Image {
            file_id: embedded.file_id.clone(),
        };
        let remote_avatar = AgentAvatar::Image {
            file_id: remote.file_id.clone(),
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
            avatar: local_avatar.clone(),
            model_selection: None,
        };
        assert!(service
            .create_agent(&actor, create.clone())
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ResourceNotFound));
        create.avatar = remote_avatar.clone();
        let created = service.create_agent(&actor, create).await.unwrap();
        let metadata = created.summary.metadata.unwrap();
        assert_eq!(metadata.avatar, remote_avatar);
        let mut update = AgentUpdateRequest {
            agent_ref: created.summary.agent_ref,
            expected_definition_revision: created.definition.definition_revision,
            expected_metadata_revision: Some(metadata.metadata_revision),
            name: format!("{id} updated"),
            enabled: true,
            description: String::new(),
            avatar: local_avatar,
            model_selection: None,
        };
        assert!(service
            .update_agent(&actor, update.clone())
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ResourceNotFound));
        update.avatar = remote_avatar.clone();
        let updated = service.update_agent(&actor, update).await.unwrap();
        assert_eq!(updated.summary.metadata.unwrap().avatar, remote_avatar);
    }
    worker.shutdown().await.unwrap();
}

async fn catalog_worker() -> (
    tempfile::TempDir,
    talos_worker::TalosWorker,
    Arc<talos_worker::manager::files::FileService>,
    TalosService,
    Arc<SqliteStorage>,
) {
    use talos_worker::{
        manager::files::{FileService, InvocationFiles},
        TalosWorker, TalosWorkerResources,
    };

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
    let worker = TalosWorker::build(
        config.clone(),
        TalosWorkerResources {
            attachment_reader: files.clone(),
            tool_image_store: InvocationFiles::for_worker(files.clone()),
            session_owner: None,
        },
    )
    .await
    .unwrap()
    .with_files(files.clone())
    .unwrap();
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        crate::test_support::with_worker_environment(
            Arc::new(TestAgentCoordinator {}),
            worker.environment(),
        ),
        config,
        None,
        storage.clone(),
    )
    .await;
    (home, worker, files, service, storage)
}
