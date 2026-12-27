//! Catalog reads require live definitions from each authorized Computer.
use crate::test_support::service_fixture::*;
use crate::{Actor, TalosService};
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
        team_id: None,
        role: None,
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
                team_id: None,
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
                team_id: None,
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
                team_id: None,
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
                team_id: None,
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
                team_id: None,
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
                team_id: None,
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
                team_id: None,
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
            team_id: None,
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
    crate::test_support::turn::TestDefinitionsRuntime,
    Arc<crate::file::FileService>,
    TalosService,
    Arc<SqliteStorage>,
) {
    catalog_runtime_with(false).await
}

async fn catalog_runtime_with(
    _separate_embedded_files: bool,
) -> (
    tempfile::TempDir,
    crate::test_support::turn::TestDefinitionsRuntime,
    Arc<crate::file::FileService>,
    TalosService,
    Arc<SqliteStorage>,
) {
    use crate::file::FileService;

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
    let disk_storage = SqliteStorage::new_with_max_connections(
        config.talos_paths().sqlite_db.to_str().unwrap(),
        1,
    )
    .await
    .unwrap();
    run_test_migrations(disk_storage.pool()).await;
    drop(disk_storage);
    let files = FileService::connect(&config).await.unwrap();
    let runtime =
        crate::test_support::turn::TestDefinitionsRuntime::open(home.path(), config.clone())
            .await
            .with_files(files.clone());
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let environment = Some(runtime.environment());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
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
                team_id: None,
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
                team_id: None,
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

async fn open_agent_catalog_instance(
    home: &std::path::Path,
    db_path: &std::path::Path,
) -> (
    crate::test_support::turn::TestDefinitionsRuntime,
    TalosService,
    Arc<SqliteAgentStore>,
    Arc<SqliteStorage>,
) {
    use crate::file::FileService;
    use talos_store::node::NodeStore;

    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.into()));
    config.apply_derived_paths();
    if config.source_path().exists() {
        config = config.reload().unwrap();
    } else {
        std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
        let mut value = serde_json::to_value(&config).unwrap();
        value["logging"].as_object_mut().unwrap().remove("file");
        value["storage"]
            .as_object_mut()
            .unwrap()
            .remove("connection_string");
        std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();
    }

    let files = FileService::connect(&config).await.unwrap();
    let runtime = crate::test_support::turn::TestDefinitionsRuntime::open(home, config.clone())
        .await
        .with_files(files);
    let storage = Arc::new(
        SqliteStorage::new(db_path.to_str().expect("UTF-8 SQLite path"))
            .await
            .unwrap(),
    );
    run_test_migrations(storage.pool()).await;
    let session_store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    node_store
        .upsert_local(talos_types::NodeStatus::Enabled, 1)
        .await
        .unwrap();
    let environment = runtime.environment();
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let event_service = Arc::new(TimelineEventService::new(session_store.clone()));
    let auth = Arc::new(TestAuthService);
    let catalog = Arc::new(SqliteAgentStore::new(storage.clone()));
    let nodes = crate::NodeAccess::local(node_store, Default::default());
    let service = TalosService::with_execution_capabilities(
        nodes,
        session_store,
        project_store,
        event_service,
        config,
        auth.clone(),
        auth,
        crate::ExecutionCapabilities::with_environment(environment),
    )
    .unwrap()
    .with_runtime_policy(RuntimePolicy::SharedServer)
    .with_agent_management(catalog.clone());
    service.refresh_local_agent_inventory().await.unwrap();
    (runtime, service, catalog, storage)
}

#[tokio::test]
async fn interrupted_agent_write_recovers_after_restart_without_leaking_pending_reservations() {
    use agent_protocol::{AgentDefinitionCreateParams, AgentDefinitionUpdateParams};
    use talos_store::agent::AgentStore;
    use talos_types::{
        AgentCreateRequest, AgentReadRequest, AgentUpdateRequest, ModelRef, ModelSelection,
    };

    let home = tempfile::tempdir().unwrap();
    let db_path = home.path().join("talos.db");
    let alice = Actor::regular("alice").with_access_token("alice");
    let reviewer_ref = AgentRef {
        node_id: talos_types::LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let helper_ref = AgentRef {
        node_id: talos_types::LOCAL_COMPUTER_ID.into(),
        agent_id: "helper".into(),
    };
    let draft_ref = AgentRef {
        node_id: talos_types::LOCAL_COMPUTER_ID.into(),
        agent_id: "draft-bot".into(),
    };
    let updated_avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Hex,
        color: AgentAvatarColor::Mint,
    };
    let model_selection = ModelSelection {
        model_ref: ModelRef {
            provider: "anthropic".into(),
            id: "claude-sonnet".into(),
        },
        reasoning_effort: None,
        agent_options: None,
    };

    {
        let (runtime, service, catalog, storage) =
            open_agent_catalog_instance(home.path(), &db_path).await;
        let created_reviewer = service
            .create_agent(
                &alice,
                AgentCreateRequest {
                    agent_ref: reviewer_ref.clone(),
                    name: "Reviewer".into(),
                    enabled: true,
                    description: "Initial".into(),
                    provider_kind: AgentProviderKind::Kernel,
                    avatar: AgentAvatar::Preset {
                        shape: AgentAvatarShape::Orbit,
                        color: AgentAvatarColor::Blue,
                    },
                    model_selection: None,
                    team_id: None,
                },
            )
            .await
            .unwrap();
        let updated_reviewer = service
            .update_agent(
                &alice,
                AgentUpdateRequest {
                    agent_ref: reviewer_ref.clone(),
                    expected_definition_revision: created_reviewer.definition.definition_revision,
                    expected_metadata_revision: created_reviewer
                        .summary
                        .metadata
                        .as_ref()
                        .map(|m| m.metadata_revision),
                    name: "Reviewer".into(),
                    enabled: true,
                    description: "With presentation".into(),
                    avatar: updated_avatar.clone(),
                    model_selection: Some(model_selection.clone()),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            updated_reviewer
                .summary
                .metadata
                .as_ref()
                .unwrap()
                .metadata_revision,
            2
        );
        service
            .create_agent(
                &alice,
                AgentCreateRequest {
                    agent_ref: helper_ref.clone(),
                    name: "Helper".into(),
                    enabled: true,
                    description: String::new(),
                    provider_kind: AgentProviderKind::Kernel,
                    avatar: AgentAvatar::Preset {
                        shape: AgentAvatarShape::Orbit,
                        color: AgentAvatarColor::Blue,
                    },
                    model_selection: None,
                    team_id: None,
                },
            )
            .await
            .unwrap();

        let environment = runtime.environment();
        let ctx = crate::access::environment_context(&alice);

        // 1. Interrupted rename: reserve pending name + persist YAML, then crash before SQLite save_agent.
        catalog
            .reserve_name(&reviewer_ref, "Reviewer Renamed")
            .await
            .unwrap();
        environment
            .update_agent_definition(
                ctx.clone(),
                AgentDefinitionUpdateParams {
                    agent_id: reviewer_ref.agent_id.clone(),
                    expected_definition_revision: updated_reviewer.definition.definition_revision,
                    name: "Reviewer Renamed".into(),
                    enabled: true,
                    description: "Renamed in YAML before crash".into(),
                },
            )
            .await
            .unwrap();

        // 2. Interrupted create: reserve pending name + persist YAML, then crash before SQLite save_agent.
        catalog.reserve_name(&draft_ref, "Draft Bot").await.unwrap();
        environment
            .create_agent_definition(
                ctx,
                AgentDefinitionCreateParams {
                    agent_id: draft_ref.agent_id.clone(),
                    name: "Draft Bot".into(),
                    enabled: true,
                    description: "Created in YAML before crash".into(),
                    provider_kind: AgentProviderKind::Kernel,
                },
            )
            .await
            .unwrap();

        // 3. Interrupted pre-YAML write: reserve pending name, then crash before YAML is updated.
        catalog
            .reserve_name(&helper_ref, "Abandoned Alias")
            .await
            .unwrap();

        let leaked_before_restart: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE pending = 1")
                .fetch_one(storage.pool())
                .await
                .unwrap();
        assert_eq!(leaked_before_restart, 3);

        runtime.shutdown().await.unwrap();
    }

    // Restart against the same TALOS_HOME and SQLite database; startup calls refresh_local_agent_inventory.
    let (runtime, service, catalog, storage) =
        open_agent_catalog_instance(home.path(), &db_path).await;

    let leaked_after_restart: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE pending = 1")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(leaked_after_restart, 0);

    // Reviewer reflects the YAML rename while preserving owner, avatar, model selection, and revision=2.
    let reviewer_after = service
        .read_agent(
            &alice,
            AgentReadRequest {
                agent_ref: reviewer_ref.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(reviewer_after.summary.name, "Reviewer Renamed");
    let metadata = reviewer_after.summary.metadata.as_ref().unwrap();
    assert_eq!(metadata.avatar, updated_avatar);
    assert_eq!(metadata.model_selection, Some(model_selection.clone()));
    assert_eq!(metadata.metadata_revision, 2);
    let stored_owner: String = sqlx::query_scalar(
        "SELECT user_id FROM agents WHERE agent_id = 'reviewer' AND pending = 0",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(stored_owner, "alice");
    assert!(catalog
        .read_agent_presentation("reviewer", "bob")
        .await
        .unwrap()
        .is_none());

    // Draft Bot from YAML is committed and its name remains protected against case-insensitive collision.
    let draft_after = service
        .read_agent(
            &alice,
            AgentReadRequest {
                agent_ref: draft_ref,
            },
        )
        .await
        .unwrap();
    assert_eq!(draft_after.summary.name, "Draft Bot");
    assert!(service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "collider".into(),
                },
                name: " draft bot ".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: updated_avatar.clone(),
                model_selection: None,
                team_id: None,
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));

    // The pre-YAML pending reservation ("Abandoned Alias") was reconciled away and can be claimed cleanly.
    let reclaimed = service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "fresh-bot".into(),
                },
                name: "Abandoned Alias".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: updated_avatar.clone(),
                model_selection: None,
                team_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(reclaimed.summary.name, "Abandoned Alias");

    // Replaying an omitting snapshot then re-observing still preserves owner, avatar, model selection, and revision.
    catalog.observe(&[]).await.unwrap();
    service.refresh_local_agent_inventory().await.unwrap();
    let reobserved = service
        .read_agent(
            &alice,
            AgentReadRequest {
                agent_ref: reviewer_ref,
            },
        )
        .await
        .unwrap();
    let reobserved_meta = reobserved.summary.metadata.unwrap();
    assert_eq!(reobserved_meta.avatar, updated_avatar);
    assert_eq!(reobserved_meta.model_selection, Some(model_selection));
    assert_eq!(reobserved_meta.metadata_revision, 2);

    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn team_lifecycle_handoff_move_and_leader_delete_guard_work_end_to_end() {
    use talos_types::{
        AgentCreateRequest, AgentDeleteRequest, AgentLeaderHandoffRequest, AgentMoveTeamRequest,
        AgentNewSuccessorSpec, AgentRole, AgentTeamCreateRequest, AgentTeamListRequest,
    };

    let (_temp, runtime, _, mut service, storage) = catalog_runtime().await;
    let catalog = Arc::new(SqliteAgentStore::new(storage.clone()));
    let nodes = crate::NodeAccess::local(
        Arc::new(talos_store::node::SqliteNodeStore::new(&storage)),
        Default::default(),
    );
    service.nodes = nodes;
    service = service.with_agent_management(catalog);
    let alice = Actor::regular("alice").with_access_token("alice");
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };

    // Default Talos team is created lazily for owner.
    let initial_teams = service
        .list_agent_teams(&alice, AgentTeamListRequest::default())
        .await
        .unwrap();
    assert_eq!(initial_teams.data.len(), 1);
    assert!(initial_teams.data[0].is_default);
    assert_eq!(initial_teams.data[0].name, "Talos");
    let default_team_id = initial_teams.data[0].team_id.clone();

    // Create a second team.
    let research_team = service
        .create_agent_team(
            &alice,
            AgentTeamCreateRequest {
                node_id: None,
                team_id: Some("team-research".into()),
                name: "Research".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(research_team.team_id, "team-research");
    assert_eq!(research_team.name, "Research");
    assert!(!research_team.is_default);

    // First agent in default team becomes Leader; second becomes Member.
    let alpha = service
        .create_agent(
            &alice,
            AgentCreateRequest {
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
                team_id: Some(default_team_id.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(alpha.summary.role, Some(AgentRole::Leader));
    assert_eq!(
        alpha.summary.team_id.as_deref(),
        Some(default_team_id.as_str())
    );

    let beta = service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: "beta".into(),
                },
                name: "Beta".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: avatar.clone(),
                model_selection: None,
                team_id: Some(default_team_id.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(beta.summary.role, Some(AgentRole::Member));

    // Attempting to delete Leader while beta remains fails before deleting definition.
    let delete_err = service
        .delete_agent(
            &alice,
            AgentDeleteRequest {
                agent_ref: alpha.summary.agent_ref.clone(),
                expected_definition_revision: alpha.definition.definition_revision,
            },
        )
        .await
        .unwrap_err();
    assert!(delete_err.is_code(talos_error::ErrorCode::Conflict));

    // Hand off leadership from alpha to beta.
    let handoff = service
        .handoff_agent_leader(
            &alice,
            AgentLeaderHandoffRequest {
                agent_ref: alpha.summary.agent_ref.clone(),
                expected_leader_revision: alpha
                    .summary
                    .metadata
                    .as_ref()
                    .unwrap()
                    .metadata_revision,
                successor_agent_id: Some("beta".into()),
                expected_successor_revision: Some(
                    beta.summary.metadata.as_ref().unwrap().metadata_revision,
                ),
                new_successor: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(handoff.previous_leader.role, Some(AgentRole::Member));
    assert_eq!(handoff.new_leader.role, Some(AgentRole::Leader));

    // Listing by team pins the new Leader (beta) first.
    let team_list = service
        .list_agents(
            &alice,
            AgentListRequest {
                team_id: Some(default_team_id.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(team_list.data.len(), 2);
    assert_eq!(team_list.data[0].agent_ref.agent_id, "beta");
    assert_eq!(team_list.data[0].role, Some(AgentRole::Leader));
    assert_eq!(team_list.data[1].agent_ref.agent_id, "alpha");
    assert_eq!(team_list.data[1].role, Some(AgentRole::Member));

    // Hand off leadership from beta to a brand new successor gamma.
    let new_handoff = service
        .handoff_agent_leader(
            &alice,
            AgentLeaderHandoffRequest {
                agent_ref: handoff.new_leader.agent_ref.clone(),
                expected_leader_revision: handoff
                    .new_leader
                    .metadata
                    .as_ref()
                    .unwrap()
                    .metadata_revision,
                successor_agent_id: None,
                expected_successor_revision: None,
                new_successor: Some(AgentNewSuccessorSpec {
                    agent_id: "gamma".into(),
                    name: "Gamma".into(),
                    enabled: true,
                    description: "New lead".into(),
                    provider_kind: AgentProviderKind::Kernel,
                    avatar: avatar.clone(),
                    model_selection: None,
                }),
            },
        )
        .await
        .unwrap();
    assert_eq!(new_handoff.new_leader.agent_ref.agent_id, "gamma");
    assert_eq!(new_handoff.new_leader.role, Some(AgentRole::Leader));
    assert_eq!(new_handoff.previous_leader.role, Some(AgentRole::Member));

    // Move gamma (Leader) to Research team while promoting beta back to Leader of default team.
    let moved = service
        .move_agent_team(
            &alice,
            AgentMoveTeamRequest {
                agent_ref: new_handoff.new_leader.agent_ref.clone(),
                expected_metadata_revision: new_handoff
                    .new_leader
                    .metadata
                    .as_ref()
                    .unwrap()
                    .metadata_revision,
                target_team_id: research_team.team_id.clone(),
                successor_agent_id: Some("beta".into()),
                expected_successor_revision: Some(
                    new_handoff
                        .previous_leader
                        .metadata
                        .as_ref()
                        .unwrap()
                        .metadata_revision,
                ),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        moved.agent.team_id.as_deref(),
        Some(research_team.team_id.as_str())
    );
    assert_eq!(moved.agent.role, Some(AgentRole::Leader));
    assert_eq!(
        moved
            .new_source_leader
            .as_ref()
            .map(|a| a.agent_ref.agent_id.as_str()),
        Some("beta")
    );

    // Filter by Research team returns only gamma.
    let research_list = service
        .list_agents(
            &alice,
            AgentListRequest {
                team_id: Some(research_team.team_id.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(research_list.data.len(), 1);
    assert_eq!(research_list.data[0].agent_ref.agent_id, "gamma");

    // Sole member gamma in Research can be deleted cleanly, leaving Research empty.
    service
        .delete_agent(
            &alice,
            AgentDeleteRequest {
                agent_ref: moved.agent.agent_ref.clone(),
                expected_definition_revision: moved.agent.definition_revision,
            },
        )
        .await
        .unwrap();

    runtime.shutdown().await.unwrap();
}
