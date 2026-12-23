use super::*;

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use axum::{routing::post, Json, Router};
use talos_error::ApiError;
use talos_types::{
    ApiResponse, ConnectionHeartbeatResponse, ConnectionLeaseResponse,
    ConnectionUnregisterResponse, ConnectionVerifyResponse, PATH_CONNECTION_HEARTBEAT,
    PATH_CONNECTION_REGISTER, PATH_CONNECTION_RENEW_LEASE, PATH_CONNECTION_UNREGISTER,
    PATH_CONNECTION_VERIFY,
};

async fn spawn_test_server(router: Router) -> (String, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (endpoint, handle)
}

#[test]
fn relay_tls_trust_handles_pem_and_ca_file() {
    let default = RelayTlsTrust::default();
    assert_eq!(default.ca_pem(), None);

    let from_pem = RelayTlsTrust::from_pem("-----BEGIN CERTIFICATE-----\nTEST\n");
    assert_eq!(
        from_pem.ca_pem(),
        Some("-----BEGIN CERTIFICATE-----\nTEST\n")
    );

    let none_file = RelayTlsTrust::from_ca_file(None).unwrap();
    assert_eq!(none_file.ca_pem(), None);

    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("ca.pem");
    std::fs::write(&ca_path, "PEM-CONTENT").unwrap();
    let loaded = RelayTlsTrust::from_ca_file(Some(&ca_path)).unwrap();
    assert_eq!(loaded.ca_pem(), Some("PEM-CONTENT"));

    let missing = RelayTlsTrust::from_ca_file(Some(&dir.path().join("missing.pem")));
    assert!(missing.unwrap_err().is_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn session_registers_publishes_lease_heartbeats_and_unregisters_on_shutdown() {
    let register_count = Arc::new(AtomicUsize::new(0));
    let heartbeat_count = Arc::new(AtomicUsize::new(0));
    let unregister_count = Arc::new(AtomicUsize::new(0));

    let reg_c = Arc::clone(&register_count);
    let hb_c = Arc::clone(&heartbeat_count);
    let unreg_c = Arc::clone(&unregister_count);

    let router = Router::new()
        .route(
            PATH_CONNECTION_REGISTER,
            post(move || {
                let reg_c = Arc::clone(&reg_c);
                async move {
                    reg_c.fetch_add(1, Ordering::SeqCst);
                    Json(ApiResponse::success(ConnectionLeaseResponse {
                        node_id: "node-1".into(),
                        owner_user_id: "owner-1".into(),
                        lease_token: "lease-tok-1".into(),
                        lease_expires_at: chrono::Utc::now().timestamp() + 90,
                        heartbeat_interval_secs: 1,
                        renew_before_secs: 30,
                    }))
                }
            }),
        )
        .route(
            PATH_CONNECTION_HEARTBEAT,
            post(move || {
                let hb_c = Arc::clone(&hb_c);
                async move {
                    hb_c.fetch_add(1, Ordering::SeqCst);
                    Json(ApiResponse::success(ConnectionHeartbeatResponse {
                        lease_expires_at: chrono::Utc::now().timestamp() + 90,
                    }))
                }
            }),
        )
        .route(
            PATH_CONNECTION_RENEW_LEASE,
            post(|| async {
                Json(ApiResponse::success(ConnectionLeaseResponse {
                    node_id: "node-1".into(),
                    owner_user_id: "owner-1".into(),
                    lease_token: "lease-tok-2".into(),
                    lease_expires_at: chrono::Utc::now().timestamp() + 90,
                    heartbeat_interval_secs: 1,
                    renew_before_secs: 30,
                }))
            }),
        )
        .route(
            PATH_CONNECTION_UNREGISTER,
            post(move || {
                let unreg_c = Arc::clone(&unreg_c);
                async move {
                    unreg_c.fetch_add(1, Ordering::SeqCst);
                    Json(ApiResponse::success(ConnectionUnregisterResponse {
                        unregistered: true,
                    }))
                }
            }),
        );

    let (endpoint, server) = spawn_test_server(router).await;
    let client = ConnectionsClient::new(&endpoint, None).unwrap();
    let cred = ConnectionAuth {
        node_id: "node-1".into(),
        token: "cred-secret".into(),
    };

    let session = ConnectionsSession::start(client, cred, None);
    assert_eq!(session.node_id(), "node-1");
    assert_eq!(session.endpoint(), endpoint);

    let mut updates = session.lease_updates();
    tokio::time::timeout(Duration::from_secs(5), async {
        while updates.borrow_and_update().is_none() {
            updates.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    assert!(session.is_connected());
    let lease = updates.borrow().clone().unwrap();
    assert_eq!(lease.auth.node_id, "node-1");
    assert_eq!(lease.auth.token, "lease-tok-1");
    assert_eq!(lease.owner_user_id, "owner-1");

    tokio::time::timeout(Duration::from_secs(5), async {
        while heartbeat_count.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    session.shutdown().await.unwrap();
    assert_eq!(register_count.load(Ordering::SeqCst), 1);
    assert_eq!(unregister_count.load(Ordering::SeqCst), 1);

    server.abort();
}

#[tokio::test]
async fn verify_saved_credential_uses_verify_endpoint_without_register_or_unregister() {
    let verify_count = Arc::new(AtomicUsize::new(0));
    let register_count = Arc::new(AtomicUsize::new(0));
    let unregister_count = Arc::new(AtomicUsize::new(0));
    let ver_c = Arc::clone(&verify_count);
    let reg_c = Arc::clone(&register_count);
    let unreg_c = Arc::clone(&unregister_count);

    let router = Router::new()
        .route(
            PATH_CONNECTION_VERIFY,
            post(move || {
                let ver_c = Arc::clone(&ver_c);
                async move {
                    ver_c.fetch_add(1, Ordering::SeqCst);
                    Json(ApiResponse::success(ConnectionVerifyResponse {
                        valid: true,
                        node_id: "node-verify".into(),
                        owner_user_id: "owner-1".into(),
                    }))
                }
            }),
        )
        .route(
            PATH_CONNECTION_REGISTER,
            post(move || {
                let reg_c = Arc::clone(&reg_c);
                async move {
                    reg_c.fetch_add(1, Ordering::SeqCst);
                    Json(ApiResponse::success(ConnectionLeaseResponse {
                        node_id: "node-verify".into(),
                        owner_user_id: "owner-1".into(),
                        lease_token: "ephemeral-lease".into(),
                        lease_expires_at: chrono::Utc::now().timestamp() + 90,
                        heartbeat_interval_secs: 15,
                        renew_before_secs: 30,
                    }))
                }
            }),
        )
        .route(
            PATH_CONNECTION_UNREGISTER,
            post(move || {
                let unreg_c = Arc::clone(&unreg_c);
                async move {
                    unreg_c.fetch_add(1, Ordering::SeqCst);
                    Json(ApiResponse::success(ConnectionUnregisterResponse {
                        unregistered: true,
                    }))
                }
            }),
        );

    let (endpoint, server) = spawn_test_server(router).await;
    let client = ConnectionsClient::new(&endpoint, None).unwrap();
    let cred = ConnectionAuth {
        node_id: "node-verify".into(),
        token: "cred-secret".into(),
    };

    ConnectionsSession::verify_saved_credential(&client, &cred, None)
        .await
        .unwrap();
    assert_eq!(verify_count.load(Ordering::SeqCst), 1);
    assert_eq!(register_count.load(Ordering::SeqCst), 0);
    assert_eq!(unregister_count.load(Ordering::SeqCst), 0);

    server.abort();

    let err_router = Router::new().route(
        PATH_CONNECTION_VERIFY,
        post(|| async {
            (
                axum::http::StatusCode::UNAUTHORIZED,
                Json(ApiResponse::<ConnectionVerifyResponse>::error(
                    ApiError::with_message(ErrorCode::Unauthenticated, "Rejected"),
                )),
            )
        }),
    );
    let (err_endpoint, err_server) = spawn_test_server(err_router).await;
    let err_client = ConnectionsClient::new(&err_endpoint, None).unwrap();
    let err = ConnectionsSession::verify_saved_credential(&err_client, &cred, None)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Unauthenticated));
    err_server.abort();
}

#[cfg(feature = "relay-client")]
#[tokio::test]
async fn verify_saved_credential_against_real_server_preserves_active_lease_and_wss_relay() {
    use axum::{response::IntoResponse, routing::get, Extension};
    use talos_app_protocol::relay::RelayRequestIdentity;
    use talos_auth::{Actor, AuthService, RequestIdentity, UserRole, UserType};
    use talos_connections::{
        run_migrations, ConnectionsConfig, ConnectionsServer, ConnectionsStore,
    };
    use talos_gateway_http::SelectedComputer;
    use talos_storage::SqliteStorage;
    use talos_types::CreateNodeRequest;

    struct VerifyTestAuth;

    #[async_trait::async_trait]
    impl AuthService for VerifyTestAuth {
        async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
            Ok(())
        }
        async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
            if token != "alice-token" {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Unknown test token",
                ));
            }
            Ok(RequestIdentity {
                user_id: "alice".into(),
                username: Some("alice".into()),
                role: UserRole::User,
                user_type: UserType::Free,
                auth_disabled: false,
                access_token: Some(token.into()),
            })
        }
    }

    async fn ping_handler(
        Extension(selected): Extension<SelectedComputer>,
        Extension(identity): Extension<RelayRequestIdentity>,
    ) -> impl IntoResponse {
        Json(ApiResponse::success(serde_json::json!({
            "computer": selected.requested_alias,
            "userId": identity.0.user_id,
        })))
    }

    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_migrations(storage.pool()).await.unwrap();
    let server = ConnectionsServer::new(
        ConnectionsStore::new(storage.pool().clone()),
        Arc::new(VerifyTestAuth),
        ConnectionsConfig::default(),
    );

    let shutdown = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let router = server.router(shutdown.clone());
    let server_stop = shutdown.clone();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(server_stop.cancelled_owned())
            .await
            .unwrap();
    });

    let created = server
        .directory()
        .create_computer(
            &Actor::regular("alice"),
            CreateNodeRequest {
                display_name: "Verify Regression Box".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let node_id = created.node.node_id.clone();
    let credential = ConnectionAuth {
        node_id: node_id.clone(),
        token: created.credential.token,
    };

    let client = ConnectionsClient::new(&base_url, None).unwrap();
    let session = ConnectionsSession::start(client.clone(), credential.clone(), None);
    let mut updates = session.lease_updates();
    tokio::time::timeout(Duration::from_secs(5), async {
        while updates.borrow_and_update().is_none() {
            updates.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let active_lease = updates.borrow().clone().unwrap();

    client
        .heartbeat(&active_lease.auth, NodeHealth::Healthy)
        .await
        .unwrap();

    let relay_stop = CancellationToken::new();
    let host_router = Router::new().route("/v1/ping", get(ping_handler));
    let relay = crate::relay_host::spawn_with_media(
        base_url.clone(),
        RelayTlsTrust::default(),
        session.lease_updates(),
        host_router,
        None,
        relay_stop.clone(),
    );

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let relay_ping = || async {
        http.get(format!("{base_url}/v1/ping"))
            .bearer_auth("alice-token")
            .header("x-talos-computer", &node_id)
            .send()
            .await
            .unwrap()
    };

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if server.directory().is_online(&node_id).await {
                let resp = relay_ping().await;
                if resp.status() == axum::http::StatusCode::OK {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    // Verify saved credential while an active session and WSS Relay socket are connected.
    ConnectionsSession::verify_saved_credential(&client, &credential, None)
        .await
        .unwrap();

    // Active lease in session and Connections server remains valid and unmodified.
    assert!(session.is_connected());
    assert_eq!(
        session
            .lease_updates()
            .borrow()
            .as_ref()
            .unwrap()
            .auth
            .token,
        active_lease.auth.token
    );
    client
        .heartbeat(&active_lease.auth, NodeHealth::Healthy)
        .await
        .unwrap();

    // WSS Relay connection remains live and forwards requests without interruption.
    assert!(server.directory().is_online(&node_id).await);
    let after_resp = relay_ping().await;
    assert_eq!(after_resp.status(), axum::http::StatusCode::OK);
    let body: serde_json::Value = after_resp.json().await.unwrap();
    assert_eq!(body["data"]["userId"], "alice");

    // Wrong credential fails cleanly without disturbing the active lease or WSS Relay.
    let bad_cred = ConnectionAuth {
        node_id: node_id.clone(),
        token: "wrong-token".into(),
    };
    let err = ConnectionsSession::verify_saved_credential(&client, &bad_cred, None)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Unauthenticated));
    assert!(server.directory().is_online(&node_id).await);
    assert_eq!(relay_ping().await.status(), axum::http::StatusCode::OK);

    relay_stop.cancel();
    let _ = relay.await;
    session.shutdown().await.unwrap();
    shutdown.cancel();
    server_task.await.unwrap();
}
