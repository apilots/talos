use super::*;
use talos_store::session::{SessionRecord, SessionStore, SessionTreeIdentity};
use talos_tools::SwarmToolRole;
use talos_types::talos::{SessionSourceProvider, SessionSourceType};
use talos_types::{
    AgentCaller, SwarmListRequest, SwarmManagementAction, SwarmStartRequest, SwarmStatus,
    SwarmToolRequest,
};

fn test_session_record(session_id: &str, user_id: &str) -> SessionRecord {
    SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: session_id.to_string(),
        agent_id: "default".to_string(),
        execution_node_id: "embedded".to_string(),
        tree_identity: SessionTreeIdentity::Primary,
        workspace_id: "default".to_string(),
        title: "Swarm Host Test".to_string(),
        user_id: user_id.to_string(),
        source_type: SessionSourceType::Cli,
        source_provider: SessionSourceProvider::Sdk,
        channel_id: None,
        thread_id: None,
        environment: None,
        created_at: 1,
        last_activity: 1,
        message_count: 0,
        latest_turn_seq: 0,
        memory_processed_until_event_seq: 0,
        usage: Default::default(),
        conf: Default::default(),
        project_id: None,
        current_directory: None,
        pinned: false,
    }
}

#[tokio::test]
async fn embedded_host_wires_swarm_service_control_and_shutdown() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "swarm-host-wiring");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".to_string();
    let worker_store = config.talos_paths().data_dir.join("worker/swarm.sqlite");

    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .expect("runtime should install session swarm and local swarm control");
    let actor = talos_service::Actor::auth_disabled();
    runtime
        .host
        .stores
        .sessions
        .insert_session_record(&test_session_record("coord-session", &actor.user_id))
        .await
        .unwrap();

    let control = runtime.worker.as_ref().unwrap().swarm_control().unwrap();
    assert_eq!(
        control.session_role("coord-session").await.unwrap(),
        SwarmToolRole::Hidden
    );

    let started = runtime
        .service
        .start_swarm(
            &actor,
            SwarmStartRequest {
                coordinator_session_id: "coord-session".into(),
                client_request_id: "req-1".into(),
                title: Some("Host Test Swarm".into()),
                objective: "Verify embedded host swarm wiring".into(),
                max_concurrency: Some(2),
                budget: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(started.swarm.status, SwarmStatus::PendingConfirmation);
    assert!(worker_store.is_file());
    assert_eq!(
        control.session_role("coord-session").await.unwrap(),
        SwarmToolRole::Coordinator
    );

    let tool_err = control
        .execute(SwarmToolRequest {
            caller: AgentCaller {
                session_id: "coord-session".into(),
                turn_id: "turn-1".into(),
                agent_id: "default".into(),
            },
            call_id: "call-1".into(),
            action: SwarmManagementAction::Status {}.into(),
        })
        .await
        .unwrap_err();
    assert!(tool_err.is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(tool_err.to_api_error().message.contains("active turn"));

    runtime.shutdown().await.unwrap();
    let _ = fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn management_runtime_checks_session_access_without_opening_swarm_state() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "swarm-product-runtime");
    config.gateway.auth = false;
    config.storage.connection_string = workspace.join("product.sqlite").to_string_lossy().into();
    let worker_store = config.talos_paths().data_dir.join("worker/swarm.sqlite");

    let runtime = super::super::application_runtime::build_product_runtime(
        config,
        Some(&test_migrations_dir()),
    )
    .await
    .unwrap();
    let err = runtime
        .service
        .list_session_swarms(
            &talos_service::Actor::auth_disabled(),
            SwarmListRequest {
                coordinator_session_id: "missing-session".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(!worker_store.exists());
    drop(runtime);
    let _ = fs::remove_dir_all(workspace);
}

#[cfg(feature = "server")]
#[tokio::test]
async fn server_without_any_worker_does_not_open_swarm_state() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "swarm-without-worker");
    config.gateway.auth = false;
    config.agent_node.embedded_worker = false;
    config.storage.connection_string = workspace.join("server.sqlite").to_string_lossy().into();
    let worker_store = config.talos_paths().data_dir.join("worker/swarm.sqlite");
    let runtime = super::super::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&test_migrations_dir()),
        crate::SessionOwnershipPolicy::default(),
        crate::LocalProduct::Server,
        Default::default(),
    )
    .await
    .unwrap();

    let error = runtime
        .service
        .start_swarm(
            &talos_service::Actor::auth_disabled(),
            SwarmStartRequest {
                coordinator_session_id: "remote-session".into(),
                client_request_id: "remote-start".into(),
                title: None,
                objective: "This Server must not start a Swarm".into(),
                max_concurrency: None,
                budget: None,
            },
        )
        .await
        .unwrap_err();
    // The Server must authorize the coordinator before checking Worker availability.
    assert!(
        error.is_code(talos_error::ErrorCode::ResourceNotFound),
        "{error:?}"
    );
    assert!(!worker_store.exists());

    runtime.shutdown().await.unwrap();
    let _ = fs::remove_dir_all(workspace);
}
