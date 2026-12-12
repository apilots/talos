use super::*;
use crate::test_support::{with_worker_environment, NoopAgentCoordinator};
use talos_config::{TalosPaths, WorkspaceConfig, WorkspaceDefinition};
use talos_storage::SqliteStorage;
use talos_store::{
    project::{MockProjectStore, ProjectRecord},
    session::DatabaseSessionStore,
};
use talos_types::SessionConf;

#[tokio::test]
async fn session_uses_worker_catalog_and_saved_workspace_after_default_changes() {
    let home = tempfile::tempdir().unwrap();
    let mut worker =
        TalosConfig::default().with_runtime_paths(TalosPaths::from_home(home.path().into()));
    worker.workspaces = WorkspaceConfig {
        default_workspace_id: "pc".into(),
        definitions: vec![
            WorkspaceDefinition::new("pc", "pc-files"),
            WorkspaceDefinition::new("other", "other-files"),
        ],
    };
    worker.llm.model = "worker-model".into();
    worker.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        reasoning_replay: Default::default(),
        reasoning_efforts: None,
        request_parameters: Default::default(),
        id: "worker-model".into(),
        name: "Worker model".into(),
        context_window: 32_768,
        reasoning: false,
        reasoning_effort: Default::default(),
        speed: Default::default(),
        input: Vec::new(),
        cost: Default::default(),
    }];
    let config = Arc::new(RwLock::new(worker));
    let coordinator = with_worker_environment(
        Arc::new(NoopAgentCoordinator),
        Arc::new(
            talos_worker::manager::Manager::new(config.clone(), Some(home.path().into()))
                .with_worktrees(Arc::new(
                    talos_worker::workspace::WorkerWorktreeService::new(
                        Arc::new(
                            talos_agent_store::WorkerExecutionStore::open(
                                &home.path().join("worker.sqlite"),
                            )
                            .await
                            .unwrap(),
                        ),
                        home.path().into(),
                    ),
                )),
        ),
    );
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    crate::test_support::run_test_migrations(storage.pool()).await;
    let nodes = crate::AgentNodeService::new(Arc::new(
        talos_store::node::DatabaseAgentNodeStore::new(&storage),
    ));
    let actor = crate::Actor::regular("user-1");
    let created = nodes
        .create_node(
            &actor,
            crate::CreateNodeRequest {
                display_name: "Catalog Worker".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let node_id = created.node.node_id;
    let principal = nodes
        .authenticate_registration(&agent_protocol::NodeAuth {
            node_id: node_id.clone(),
            token: created.credential.token,
        })
        .await
        .unwrap();
    nodes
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
    let store = Arc::new(DatabaseSessionStore::new(storage).await.unwrap());
    let service = SessionService::new(
        store,
        Arc::new(MockProjectStore::new()),
        TalosConfig::default(),
        coordinator,
    )
    .with_managed_nodes(nodes.into());
    let record = service
        .create_session(CreateSessionParams {
            session_id: Some("remote-session".into()),
            source: talos_types::talos::SessionSource::http(),
            user_id: "user-1".into(),
            target_agent: "default".into(),
            execution_node_id: node_id.clone(),
            model_selection: None,
            conf: None,
            workspace_id: "pc".into(),
            project_id: None,
            current_directory: None,
        })
        .await
        .unwrap();
    assert_eq!(
        record.conf.model_selection.as_ref().unwrap().model_ref.id,
        "worker-model"
    );
    assert_eq!(
        service.session_info(&record).await.unwrap().node_id,
        node_id
    );
    assert_eq!(
        service.session_info(&record).await.unwrap().session_kind,
        talos_types::SessionKind::Standard
    );
    config.write().unwrap().workspaces.default_workspace_id = "other".into();
    let context = service
        .build_agent_context(&record, AgentTurnRef::new(&record.id, "turn-1"))
        .await
        .unwrap();
    assert_eq!(context.session.workspace.workspace_id, "pc");
    assert_eq!(
        context.session.workspace.root,
        home.path().join("pc-files/user-1")
    );
    assert_eq!(context.model.unwrap().model.id, "worker-model");
    let mut fork = record.clone();
    fork.id = "retained-namespace".into();
    service
        .session_store
        .insert_session_with_fork_boundary(&fork, "anonymous", 1)
        .await
        .unwrap();
    let scope = service.build_agent_session_context(&fork).await.unwrap();
    assert_eq!(scope.workspace.user_id, "anonymous");
    assert_eq!(scope.workspace.root, home.path().join("pc-files/anonymous"));
    config
        .write()
        .unwrap()
        .workspaces
        .definitions
        .retain(|definition| definition.workspace_id != "pc");
    assert!(service
        .build_agent_session_context(&record)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
    assert_eq!(
        service.session_info(&record).await.unwrap().id,
        "remote-session"
    );
}

#[tokio::test]
async fn project_binding_rejects_another_worker_before_session_is_persisted() {
    let project = ProjectRecord {
        execution_node_id: "worker-a".into(),
        project_id: "project-1".into(),
        name: "Project".into(),
        user_id: "user-1".into(),
        directory: "/worker-only".into(),
        status: Default::default(),
        created_at: 1,
        updated_at: 1,
        session_count: 0,
    };
    let service = crate::test_support::session_service(
        Arc::new(talos_store::session::MockSessionStore::new()),
        Arc::new(MockProjectStore::new().with_project(project)),
        TalosConfig::default(),
    )
    .await;
    let result = service
        .create_session(CreateSessionParams {
            session_id: Some("session-1".into()),
            source: talos_types::talos::SessionSource::http(),
            user_id: "user-1".into(),
            target_agent: "default".into(),
            execution_node_id: "worker-b".into(),
            model_selection: None,
            conf: Some(SessionConf::default()),
            workspace_id: "default".into(),
            project_id: Some("project-1".into()),
            current_directory: None,
        })
        .await;
    assert!(result
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
}
