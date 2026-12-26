use super::*;
use std::sync::{Arc, RwLock};
use talos_agent_api::AgentTurnRef;
use talos_config::{TalosPaths, WorkspaceConfig, WorkspaceDefinition};
use talos_store::{project::SqliteProjectStore, session::SqliteSessionStore};
use talos_types::{TalosConfig, LOCAL_COMPUTER_ID};

#[tokio::test]
async fn session_uses_local_catalog_and_saved_workspace_after_default_changes() {
    let home = tempfile::tempdir().unwrap();
    let mut cfg =
        TalosConfig::default().with_runtime_paths(TalosPaths::from_home(home.path().into()));
    cfg.workspaces = WorkspaceConfig {
        default_workspace_id: "pc".into(),
        definitions: vec![
            WorkspaceDefinition::new("pc", "pc-files"),
            WorkspaceDefinition::new("other", "other-files"),
        ],
    };
    cfg.llm.model = "local-model".into();
    cfg.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Local model".into(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new("local-model")
    }];
    let config = Arc::new(RwLock::new(cfg));
    let history = Arc::new(
        talos_store::SqliteExecutionStore::open(&home.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let environment = Arc::new(
        crate::computer::Manager::new(config.clone(), Some(home.path().into())).with_worktrees(
            Arc::new(crate::workspace::WorktreeService::new(
                history.clone(),
                home.path().into(),
            )),
        ),
    );
    let mut capabilities = crate::turns::ExecutionCapabilities::with_environment(environment);
    capabilities.test_fixture_mut().execution_store = Some(history);
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    use talos_store::node::NodeStore;
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    node_store
        .upsert_local(talos_types::NodeStatus::Enabled, 1)
        .await
        .unwrap();
    let node_id = LOCAL_COMPUTER_ID.to_string();
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let service = SessionService::new(
        store,
        Arc::new(SqliteProjectStore::new(storage).await.unwrap()),
        Some(crate::NodeAccess::local(node_store, Default::default())),
        &capabilities,
    );
    let record = service
        .create_session(CreateSessionParams {
            session_id: Some("remote-session".into()),
            source: talos_types::talos::SessionSource::http(),
            user_id: "user-1".into(),
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: None,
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
        "local-model"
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
    assert!(context.session.workspace.root.as_os_str().is_empty());
    assert!(context.model.is_none());
    assert_eq!(context.model_selection.model_ref.id, "local-model");
    let workspace = || async {
        service
            .local_environment(&node_id, &record.user_id)
            .await
            .unwrap()
            .workspace_info(SessionService::environment_context(
                &record.user_id,
                Some(context.session.workspace.workspace_id.clone()),
            ))
            .await
    };
    assert_eq!(
        std::path::PathBuf::from(workspace().await.unwrap().user_workspace_dir),
        home.path().join("pc-files/user-1")
    );
    let mut fork = record.clone();
    fork.id = "retained-namespace".into();
    service
        .session_store
        .insert_session_in_workspace(&fork, "anonymous")
        .await
        .unwrap();
    let scope = service
        .build_agent_session_context(&fork.binding())
        .await
        .unwrap();
    assert_eq!(scope.workspace.user_id, "anonymous");
    assert!(scope.workspace.root.as_os_str().is_empty());
    config
        .write()
        .unwrap()
        .workspaces
        .definitions
        .retain(|definition| definition.workspace_id != "pc");
    assert_eq!(
        service
            .build_agent_session_context(&record.binding())
            .await
            .unwrap(),
        context.session
    );
    assert!(workspace()
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
    assert_eq!(
        service.session_info(&record).await.unwrap().id,
        "remote-session"
    );
}
