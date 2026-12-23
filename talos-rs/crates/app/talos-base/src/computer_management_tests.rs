use super::*;

use std::{path::Path, sync::Arc};

use axum::{routing::post, Json, Router};
use talos_auth::{AuthService, RequestIdentity, UserRole, UserType};
use talos_config::{Config, TalosPaths};
use talos_connections::{run_migrations, ConnectionsConfig, ConnectionsServer, ConnectionsStore};
use talos_service::{Actor, ComputerManagement};
use talos_storage::SqliteStorage;
use talos_types::{
    ApiResponse, ConnectionAuth, CreateNodeRequest, CreatedNode, NodeCredential, NodeHealth,
    NodeInfo, NodeMode, NodeStatus,
};
use tokio_util::sync::CancellationToken;

struct TestAuth;

#[async_trait::async_trait]
impl AuthService for TestAuth {
    async fn logout(&self, _: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        let user_id = match token {
            "alice-token" => "alice",
            "bob-token" => "bob",
            _ => {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Unknown test token",
                ))
            }
        };
        Ok(RequestIdentity {
            user_id: user_id.into(),
            username: Some(user_id.into()),
            role: UserRole::User,
            user_type: UserType::Free,
            auth_disabled: false,
            access_token: Some(token.into()),
        })
    }
}

fn alice_actor() -> Actor {
    Actor::regular("alice").with_access_token("alice-token")
}

async fn runtime_with_agent_url(
    home: &Path,
    agent_base_url: String,
) -> crate::TalosApplicationRuntime {
    let paths = TalosPaths::from_home(home.to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.gateway.auth = true;
    config.agent.kernel.tools.enable_mcp_tools = false;
    config.cloud.agent_base_url = agent_base_url;
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: config.llm.model.clone(),
        context_window: 32768,
        ..talos_config::ProviderModelConfig::new(config.llm.model.clone())
    }];
    crate::tests::persist_fixture_config(&config);
    let mut runtime = crate::build_application_runtime_with_migration_dir(
        config,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    runtime.auth_service = Arc::new(TestAuth);
    runtime
}

#[tokio::test]
async fn gateway_create_computer_validates_endpoint_trimmed_display_name_conflicts_and_owner() {
    let home = tempfile::tempdir().unwrap();
    let conn_db = home.path().join("connections.db");
    let conn_storage = SqliteStorage::new(conn_db.to_str().unwrap()).await.unwrap();
    run_migrations(conn_storage.pool()).await.unwrap();
    let connections = ConnectionsServer::new(
        ConnectionsStore::new(conn_storage.pool().clone()),
        Arc::new(TestAuth),
        ConnectionsConfig::default(),
    );

    let stop = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = connections.router(stop.clone());
    let server_stop = stop.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(server_stop.cancelled_owned())
            .await
            .unwrap();
    });

    let base_url = format!("http://{addr}");
    let runtime = runtime_with_agent_url(home.path(), base_url.clone()).await;
    let management = GatewayComputerManagement {
        host: Arc::downgrade(&runtime.host),
        config: runtime.config.clone(),
    };
    let row_count = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM agent_nodes")
            .fetch_one(conn_storage.pool())
            .await
            .unwrap()
    };

    let expires_at = chrono::Utc::now().timestamp() + 3600;
    let actor = alice_actor();

    // (a) Non-null endpoint rejected BEFORE submitting to Connections, with zero DB rows created.
    for endpoint in ["https://remote.example", ""] {
        let err = management
            .create(
                &actor,
                CreateNodeRequest {
                    display_name: "Endpoint Node".into(),
                    endpoint: Some(endpoint.into()),
                    owner_user_id: None,
                    credential_expires_at: expires_at,
                },
            )
            .await
            .err()
            .expect("endpoint must be rejected");
        assert!(err.is_code(ErrorCode::InvalidRequest));
        assert_eq!(row_count().await, 0);
    }

    // (b) display_name with leading/trailing spaces succeeds and delivers the one-time credential cleanly.
    let created = match management
        .create(
            &actor,
            CreateNodeRequest {
                display_name: "  My Studio Mac  ".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: expires_at,
            },
        )
        .await
    {
        Ok(created) => created,
        Err(err) => panic!("trimmed display_name should succeed: {err}"),
    };
    assert_eq!(created.node.display_name, "My Studio Mac");
    assert_eq!(created.node.endpoint, None);
    assert_eq!(created.credential.node_id, created.node.node_id);
    assert!(!created.credential.token.is_empty());
    assert_eq!(row_count().await, 1);

    let client = crate::connections_client::ConnectionsClient::new(&base_url, None).unwrap();
    let verified = client
        .verify(&ConnectionAuth {
            node_id: created.credential.node_id.clone(),
            token: created.credential.token.clone(),
        })
        .await
        .unwrap();
    assert_eq!(verified.node_id, created.node.node_id);
    assert_eq!(verified.owner_user_id, "alice");

    // (c) Duplicate display_name conflict creates zero extra rows.
    let dup_err = management
        .create(
            &actor,
            CreateNodeRequest {
                display_name: "  my studio mac ".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: expires_at,
            },
        )
        .await
        .err()
        .expect("duplicate display_name must conflict");
    assert!(dup_err.is_code(ErrorCode::AlreadyExists));
    assert_eq!(row_count().await, 1);

    // (d) Mismatched owner rejected before submitting and never leaks credentials.
    let owner_err = management
        .create(
            &actor,
            CreateNodeRequest {
                display_name: "Bob Node".into(),
                endpoint: None,
                owner_user_id: Some("bob".into()),
                credential_expires_at: expires_at,
            },
        )
        .await
        .err()
        .expect("mismatched owner must be denied");
    assert!(owner_err.is_code(ErrorCode::PermissionDenied));
    assert_eq!(row_count().await, 1);

    runtime.shutdown_host().await.unwrap();
    runtime.shutdown().await.unwrap();
    stop.cancel();
    server.await.unwrap();
}

#[tokio::test]
async fn gateway_create_computer_rejects_mismatched_response_owner_and_local_id_without_leaking_credentials(
) {
    let home = tempfile::tempdir().unwrap();
    let expires_at = chrono::Utc::now().timestamp() + 3600;
    let mode = Arc::new(std::sync::Mutex::new("mismatched-owner"));
    let mode_state = Arc::clone(&mode);

    let router = Router::new().route(
        "/v1/computers",
        post(move |Json(req): Json<CreateNodeRequest>| {
            let mode_state = Arc::clone(&mode_state);
            async move {
                let kind = *mode_state.lock().unwrap();
                let (node_id, owner_user_id) = match kind {
                    "mismatched-owner" => ("node-foreign".to_owned(), Some("bob".to_owned())),
                    "local-id" => (
                        talos_types::LOCAL_COMPUTER_ID.to_owned(),
                        Some("alice".to_owned()),
                    ),
                    _ => unreachable!(),
                };
                let now = chrono::Utc::now().timestamp();
                Json(ApiResponse::success(CreatedNode {
                    node: NodeInfo {
                        node_id: node_id.clone(),
                        display_name: req.display_name,
                        mode: NodeMode::Remote,
                        endpoint: None,
                        status: NodeStatus::Enabled,
                        health: NodeHealth::Unknown,
                        lease_expires_at: None,
                        last_heartbeat_at: None,
                        created_at: now,
                        updated_at: now,
                        owner_user_id,
                        available: false,
                        credential_expires_at: Some(req.credential_expires_at),
                        system_info: None,
                    },
                    credential: NodeCredential {
                        node_id,
                        token: "secret-that-must-not-leak".into(),
                        expires_at: req.credential_expires_at,
                    },
                }))
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let runtime = runtime_with_agent_url(home.path(), format!("http://{addr}")).await;
    let management = GatewayComputerManagement {
        host: Arc::downgrade(&runtime.host),
        config: runtime.config.clone(),
    };
    let actor = alice_actor();

    for case in ["mismatched-owner", "local-id"] {
        *mode.lock().unwrap() = case;
        let err = management
            .create(
                &actor,
                CreateNodeRequest {
                    display_name: "  Safe Box  ".into(),
                    endpoint: None,
                    owner_user_id: None,
                    credential_expires_at: expires_at,
                },
            )
            .await
            .err()
            .expect("malformed response must be rejected");
        assert!(
            err.is_code(ErrorCode::PermissionDenied),
            "case {case} must fail with PermissionDenied, got {err}"
        );
    }

    runtime.shutdown_host().await.unwrap();
    runtime.shutdown().await.unwrap();
    server.abort();
}
