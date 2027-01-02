use super::*;
use axum::extract::ws::WebSocketUpgrade;
use axum::{body::Body, extract::Extension, http::Request, routing::get, routing::post};
use std::sync::atomic::{AtomicUsize, Ordering};
use talos_app_protocol::relay::{RelayRouteRegistration, RelayToHost, RELAY_VERSION};
use talos_auth::Actor;
use talos_connections::{run_migrations, ConnectionsDirectory, ConnectionsStore};
use talos_error::ErrorCode;
use talos_relay_server::RelayAuthority;
use talos_storage::SqliteStorage;
use talos_types::{ConnectionAuth, ConnectionRegisterRequest, CreateNodeRequest};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

struct RecordingDirectoryAuthority {
    directory: Arc<ConnectionsDirectory>,
    registrations: Mutex<Vec<(String, String, RelayRouteRegistration)>>,
}

#[async_trait::async_trait]
impl RelayAuthority for RecordingDirectoryAuthority {
    fn admit_delivery(
        &self,
        actor: &Actor,
        computer_id: &str,
        principal: &talos_relay_server::RelayLeasePrincipal,
    ) -> TalosResult<talos_app_protocol::relay::RelayRequestIdentity> {
        self.directory.admit_delivery(actor, computer_id, principal)
    }

    async fn authenticate_lease(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<talos_relay_server::RelayLeasePrincipal> {
        self.directory.authenticate_lease(auth).await
    }

    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<talos_relay_server::RelayLeasePrincipal> {
        self.directory.revalidate_connection(auth).await
    }

    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync> {
        self.directory.lock_lifecycle(node_id).await
    }

    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()> {
        self.directory.authorize_target(actor, computer_id).await
    }

    async fn register_response_route(
        &self,
        actor: &Actor,
        auth: &ConnectionAuth,
        registration: &RelayRouteRegistration,
    ) -> TalosResult<()> {
        self.registrations.lock().await.push((
            actor.user_id.clone(),
            auth.node_id.clone(),
            registration.clone(),
        ));
        Ok(())
    }
}

async fn start_handshake_fixture() -> (
    Actor,
    String,
    talos_relay_server::RelayServer,
    Arc<RecordingDirectoryAuthority>,
    String,
    watch::Receiver<Option<ConnectionLeaseUpdate>>,
    watch::Sender<Option<ConnectionLeaseUpdate>>,
    CancellationToken,
    JoinHandle<()>,
) {
    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_migrations(storage.pool()).await.unwrap();
    let presence = talos_relay_server::RelayPresence::new();
    let directory = Arc::new(ConnectionsDirectory::new(
        ConnectionsStore::new(storage.pool().clone()),
        presence.clone(),
    ));
    let owner = Actor::regular("handshake-owner");
    let now = chrono::Utc::now().timestamp();
    let created = directory
        .create_computer(
            &owner,
            CreateNodeRequest {
                display_name: "HandshakeHost".into(),
                owner_user_id: None,
                credential_expires_at: now + 3600,
            },
        )
        .await
        .unwrap();
    let credential = ConnectionAuth {
        node_id: created.credential.node_id.clone(),
        token: created.credential.token,
    };
    let registration = directory
        .register(&credential, ConnectionRegisterRequest { system_info: None })
        .await
        .unwrap();
    let authority = Arc::new(RecordingDirectoryAuthority {
        directory,
        registrations: Mutex::new(Vec::new()),
    });
    let relay = talos_relay_server::RelayServer::with_presence(authority.clone(), presence);
    let shutdown = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server_router = relay.routes(shutdown.clone());
    let ending = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, server_router)
            .with_graceful_shutdown(ending.cancelled_owned())
            .await
            .unwrap()
    });
    let (lease_tx, leases) = watch::channel(Some(ConnectionLeaseUpdate {
        auth: ConnectionAuth {
            node_id: credential.node_id.clone(),
            token: registration.lease_token,
        },
        owner_user_id: registration.owner_user_id,
        lease_expires_at: registration.lease_expires_at,
    }));
    (
        owner,
        credential.node_id,
        relay,
        authority,
        endpoint,
        leases,
        lease_tx,
        shutdown,
        server,
    )
}

#[tokio::test]
async fn single_version_handshake_exchanges_requests_and_always_preserves_route_registration() {
    let (owner, node_id, relay, authority, endpoint, leases, lease_tx, shutdown, server) =
        start_handshake_fixture().await;
    let seen_preview_origin = Arc::new(Mutex::new(None::<String>));
    let seen_preview_clone = seen_preview_origin.clone();
    let host_router = Router::new().route(
        "/v1/test-op",
        post(
            move |preview_origin: Option<
                Extension<talos_app_protocol::relay::RelayPreviewOrigin>,
            >| {
                let seen_preview_clone = seen_preview_clone.clone();
                async move {
                    *seen_preview_clone.lock().await = preview_origin.map(|ext| ext.0 .0);
                    let reg = RelayRouteRegistration::DesktopMedia {
                        ticket_digest: "b".repeat(64),
                        media_stream_id: "stream-v1".into(),
                        expires_at: chrono::Utc::now().timestamp() + 30,
                    };
                    let mut response = axum::response::IntoResponse::into_response("ok");
                    response.extensions_mut().insert(reg);
                    response
                }
            },
        ),
    );

    let stop = CancellationToken::new();
    let host = spawn_with_failures(
        endpoint,
        RelayTlsTrust::default(),
        leases,
        host_router,
        None,
        None,
        stop.clone(),
    );

    let response = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let mut req = Request::builder()
                .method("POST")
                .uri("/v1/test-op")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut()
                .insert(talos_app_protocol::relay::RelayPreviewOrigin(
                    "https://preview.example.test/".into(),
                ));
            match relay.forward(&owner, &node_id, req).await {
                Ok(resp) => break resp,
                Err(err) if err.is_code(ErrorCode::ServiceUnavailable) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(err) => panic!("unexpected relay error: {err:?}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    assert!(!authority.registrations.lock().await.is_empty());
    assert_eq!(
        seen_preview_origin.lock().await.as_deref(),
        Some("https://preview.example.test/")
    );

    stop.cancel();
    let _ = host.await;
    let _ = lease_tx.send(None);
    shutdown.cancel();
    let _ = server.await;
}

#[tokio::test]
async fn malformed_or_unsupported_handshake_is_fatal_without_retry_loop_or_token_leak() {
    let secret_token = "super-secret-lease-token-never-expose";

    for (case, reply_json) in [
        (
            "error-unsupported-version",
            serde_json::to_string(&RelayToHost::Error {
                error: talos_error::TalosError::new(
                    ErrorCode::InvalidRequest,
                    format!("Unsupported product relay version (expected {RELAY_VERSION})."),
                )
                .to_api_error(),
            })
            .unwrap(),
        ),
        (
            "ready-wrong-version",
            serde_json::to_string(&RelayToHost::Ready {
                version: RELAY_VERSION + 1,
            })
            .unwrap(),
        ),
        (
            "malformed-ready-json",
            r#"{"type":"ready","data":{"version":1,"extraField":"unexpected"}}"#.to_string(),
        ),
    ] {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = attempts.clone();
        let app = Router::new().route(
            "/talos/product/connect",
            get(move |ws: WebSocketUpgrade| {
                let attempts_srv = attempts_srv.clone();
                let reply_json = reply_json.clone();
                async move {
                    attempts_srv.fetch_add(1, Ordering::SeqCst);
                    ws.on_upgrade(move |mut socket| async move {
                        let _ = socket.recv().await;
                        let _ = socket
                            .send(axum::extract::ws::Message::Text(reply_json))
                            .await;
                        let _ = socket.close().await;
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let shutdown = CancellationToken::new();
        let ending = shutdown.clone();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(ending.cancelled_owned())
                .await
                .unwrap();
        });

        let (_lease_tx, leases) = watch::channel(Some(ConnectionLeaseUpdate {
            auth: ConnectionAuth {
                node_id: "node-mismatch".into(),
                token: secret_token.into(),
            },
            owner_user_id: "alice".into(),
            lease_expires_at: chrono::Utc::now().timestamp() + 300,
        }));
        let (failure_tx, failure_rx) = watch::channel(None);
        let stop = CancellationToken::new();
        let handle = spawn_with_failures(
            endpoint,
            RelayTlsTrust::default(),
            leases,
            Router::new(),
            None,
            Some(failure_tx),
            stop.clone(),
        );

        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("fatal handshake failure must exit without reconnecting")
            .unwrap();
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "{case}: must attempt handshake once without reconnect loop"
        );
        let reported = failure_rx
            .borrow()
            .clone()
            .expect("diagnostic failure recorded");
        assert_eq!(reported.code, ErrorCode::InvalidRequest);
        assert!(!reported.message.contains(secret_token));

        stop.cancel();
        shutdown.cancel();
        let _ = srv.await;
    }
}
