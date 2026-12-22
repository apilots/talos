//! Registered Worker automation with a local model tool; requires the controlled upstream.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use talos_auth::{AuthService, RequestIdentity, UserRole};
use talos_config::{AgentNodeRunnerConfig, AgentNodeTransport, Config, TalosPaths};
use talos_connections::{run_migrations, ConnectionsConfig, ConnectionsServer, ConnectionsStore};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::GatewayClient;
use talos_storage::SqliteStorage;
use talos_types::{
    AgentUserContent, AgentUserInput, AutomationTurnOrigin, CreateNodeRequest, GoalStatus,
    SessionActiveTurnRequest, SessionAutomationReadRequest, SessionHistoryRequest, SkillScope,
    SkillsListRequest, StartTurnRequest, UserPermissionMode,
};
use tokio_util::sync::CancellationToken;

struct TestAuth;

#[async_trait::async_trait]
impl AuthService for TestAuth {
    async fn logout(&self, _: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        if token != "user-1" {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "User token is invalid",
            ));
        }
        Ok(RequestIdentity {
            user_id: "user-1".into(),
            username: None,
            role: UserRole::User,
            user_type: Default::default(),
            auth_disabled: false,
            access_token: Some(token.into()),
        })
    }
}

fn fixture_directory() -> PathBuf {
    std::env::var_os("TALOS_AUTOMATION_FIXTURE_DIR")
        .map(PathBuf::from)
        .expect("Run through 09_app_server/automation_e2e with its controlled model")
}

fn config(home: &Path) -> Config {
    let source = std::env::var_os("TALOS_AUTOMATION_FIXTURE_CONFIG")
        .expect("controlled fixture config is required");
    let config: Config = serde_json::from_slice(&std::fs::read(source).unwrap()).unwrap();
    let paths = TalosPaths::from_home(home.into());
    paths.ensure_base_dirs().unwrap();
    let mut config = config.with_runtime_paths(paths);
    config.apply_derived_paths();
    config.gateway.auth = true;
    config.agent_node.control_plane = None;
    config.agent_node.runner = None;
    persist(&config);
    config
}

fn persist(config: &Config) {
    crate::tests::persist_fixture_config(config);
}

#[tokio::test]
#[ignore = "requires controlled automation model; run 24_automation/01_session_automation"]
async fn automation_worker_business_outbound() {
    run(Finish::Complete).await;
}

#[tokio::test]
#[ignore = "requires controlled automation model; run 24_automation/01_session_automation"]
async fn automation_worker_business_websocket_interrupt() {
    run(Finish::Interrupt).await;
}

#[tokio::test]
#[ignore = "requires controlled automation model; run 24_automation/01_session_automation"]
async fn automation_worker_business_outbound_survives_owner_shutdown() {
    run(Finish::OwnerShutdown).await;
}

#[derive(Clone, Copy, Debug)]
enum Finish {
    Complete,
    Interrupt,
    OwnerShutdown,
}

async fn run(finish: Finish) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let home = tempfile::tempdir().unwrap();
    let conn_storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_migrations(conn_storage.pool()).await.unwrap();
    let connections = ConnectionsServer::new(
        ConnectionsStore::new(conn_storage.pool().clone()),
        Arc::new(TestAuth),
        ConnectionsConfig::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let router = connections.router(stop.clone());
    let shutdown = stop.clone();
    let serving = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });
    let endpoint = format!("http://{address}");

    let actor = talos_auth::Actor::regular("user-1");
    let created = connections
        .directory()
        .create_computer(
            &actor,
            CreateNodeRequest {
                display_name: "Automation Outbound".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let node_id = created.node.node_id;

    let mut worker_config = config(&home.path().join("worker"));
    let credential = worker_config
        .talos_paths()
        .conf_dir
        .join("worker.credential");
    talos_fs::write_bytes_with(
        &credential,
        created.credential.token.as_bytes(),
        talos_fs::WriteOptions::default().with_permissions(talos_fs::FilePermissions::unix(0o600)),
    )
    .unwrap();
    worker_config.cloud.agent_base_url = endpoint.clone();
    worker_config.agent_node.runner = Some(AgentNodeRunnerConfig {
        transport: Some(AgentNodeTransport::Outbound),
        node_id: node_id.clone(),
        control_plane_endpoint: endpoint.clone(),
        credential_file: credential,
        trusted_ca_file: None,
    });
    persist(&worker_config);

    let worker_runtime = crate::build_application_runtime_with_migration_dir(
        worker_config,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();

    let mut client = talos_sdk::AppServerClient::connect_product_http(
        &endpoint,
        "user-1".into(),
        node_id.clone(),
        None,
    )
    .unwrap();

    let skill = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(skills) = client
                .list_skills(SkillsListRequest {
                    node_id: None,
                    include_disabled: false,
                })
                .await
            {
                if let Some(skill) = skills.data.into_iter().find(|skill| {
                    skill.scope == SkillScope::System
                        && skill.name == "goal"
                        && skill.enabled
                        && skill.read_only
                }) {
                    break skill;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("real Worker environment was not published");

    let case = format!("goal_{}", uuid::Uuid::new_v4().simple());
    let session = uuid::Uuid::new_v4().to_string();
    client
        .start_turn(StartTurnRequest {
            agent_id: None,
            git_placement: None,
            node_id: None,
            session_id: session.clone(),
            input: AgentUserInput {
                content: vec![
                    AgentUserContent::Text {
                        text: format!("AUTO_CASE={case} controlled automation work"),
                    },
                    AgentUserContent::SkillSelection {
                        name: skill.name,
                        path: skill.path.to_string_lossy().into(),
                    },
                ],
            },
            model_selection: None,
            user_permission_mode: Some(UserPermissionMode::FullAccess),
            project_id: None,
            current_directory: None,
            client_request_id: Some(uuid::Uuid::new_v4().to_string()),
        })
        .await
        .unwrap();

    let gate = fixture_directory().join(format!("{case}.work-1"));
    tokio::time::timeout(Duration::from_secs(30), async {
        while !gate.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("registered Worker did not execute the automatic Goal Turn");

    let active = client
        .get_active_turn(SessionActiveTurnRequest {
            session_id: session.clone(),
        })
        .await
        .unwrap()
        .active_turn
        .unwrap();
    let origin = active
        .active_turn
        .automation_input
        .clone()
        .expect("remote automatic Input provenance missing");
    assert!(matches!(origin.origin, AutomationTurnOrigin::Goal { .. }));

    if matches!(finish, Finish::OwnerShutdown) {
        stop.cancel();
        serving.await.unwrap();
        std::fs::write(
            fixture_directory().join(format!("{case}.release-work-1")),
            "released",
        )
        .unwrap();
        let completed = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let state = worker_runtime
                    .gateway
                    .session_automation(
                        &actor,
                        SessionAutomationReadRequest {
                            session_id: session.clone(),
                        },
                    )
                    .await
                    .unwrap();
                if state
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.status == GoalStatus::Complete)
                {
                    let history = worker_runtime
                        .gateway
                        .get_session_history(
                            &actor,
                            SessionHistoryRequest {
                                passive: false,
                                sort: None,
                                session_id: session.clone(),
                                cursor: None,
                                limit: Some(100),
                            },
                        )
                        .await
                        .unwrap();
                    if let Some(turn) = history
                        .data
                        .into_iter()
                        .find(|turn| turn.identity == active.active_turn.identity)
                    {
                        break turn;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("independent Worker must finish its admitted Turn after server shutdown");
        assert!(matches!(
            completed.result,
            talos_agent_api::AgentRunResult::Completed(_)
        ));
        std::fs::write(
            fixture_directory().join(format!("remote-Outbound-{finish:?}-business.json")),
            serde_json::to_vec_pretty(&completed).unwrap(),
        )
        .unwrap();
        let _ = client.shutdown().await;
        worker_runtime.shutdown().await.unwrap();
        worker_runtime.shutdown_host().await.unwrap();
        return;
    }

    if matches!(finish, Finish::Interrupt) {
        client
            .interrupt_turn(talos_agent_api::InterruptTurnRequest {
                identity: active.active_turn.identity.clone(),
            })
            .await
            .unwrap();
    }
    std::fs::write(
        fixture_directory().join(format!("{case}.release-work-1")),
        "released",
    )
    .unwrap();

    let completed = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let state = client
                .session_automation(SessionAutomationReadRequest {
                    session_id: session.clone(),
                })
                .await
                .unwrap();
            if matches!(finish, Finish::Interrupt)
                || state
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.status == GoalStatus::Complete)
            {
                let history = client
                    .get_session_history(SessionHistoryRequest {
                        passive: false,
                        sort: None,
                        session_id: session.clone(),
                        cursor: None,
                        limit: Some(100),
                    })
                    .await
                    .unwrap();
                if let Some(turn) = history
                    .data
                    .into_iter()
                    .find(|turn| turn.identity == active.active_turn.identity)
                {
                    assert_eq!(turn.automation_input.as_ref(), Some(&origin));
                    break turn;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("remote Goal Tool/Service/settlement did not complete");
    match (finish, &completed.result) {
        (Finish::Complete, talos_agent_api::AgentRunResult::Completed(_)) => {}
        (Finish::Interrupt, talos_agent_api::AgentRunResult::Failed(result)) => {
            assert_eq!(result.failure.error.code, ErrorCode::Cancelled);
        }
        _ => panic!("unexpected Worker settlement: {:?}", completed.result),
    }
    std::fs::write(
        fixture_directory().join(format!("remote-Outbound-{finish:?}-business.json")),
        serde_json::to_vec_pretty(&completed).unwrap(),
    )
    .unwrap();
    let _ = client.shutdown().await;
    stop.cancel();
    serving.await.unwrap();
    worker_runtime.shutdown_host().await.unwrap();
    worker_runtime.shutdown().await.unwrap();
}
