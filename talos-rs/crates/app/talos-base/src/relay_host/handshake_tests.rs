use super::*;
use axum::extract::ws::WebSocketUpgrade;
use axum::{body::Body, extract::Extension, http::Request, routing::get, routing::post};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use talos_app_protocol::relay::{
    RelayCapability, RelayHandshakePolicy, RelayRouteRegistration, RelayToHost, RELAY_MIN_VERSION,
    RELAY_VERSION,
};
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
        computer_id: &str,
        registration: &RelayRouteRegistration,
    ) -> TalosResult<()> {
        self.registrations.lock().await.push((
            actor.user_id.clone(),
            computer_id.to_owned(),
            registration.clone(),
        ));
        Ok(())
    }
}

async fn start_handshake_fixture(
    server_policy: RelayHandshakePolicy,
) -> (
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
    let relay = talos_relay_server::RelayServer::with_presence(authority.clone(), presence)
        .with_handshake_policy(server_policy);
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
async fn handshake_matrix_v1_and_v2_upgrade_orders_negotiate_only_agreed_capabilities() {
    for (label, host_policy, server_policy, expect_route_reg, expect_preview_origin) in [
        (
            "v1-host-v2-relay",
            RelayHandshakePolicy::v1(),
            RelayHandshakePolicy::default(),
            false,
            false,
        ),
        (
            "v2-host-v1-relay",
            RelayHandshakePolicy::default(),
            RelayHandshakePolicy::v1(),
            false,
            false,
        ),
        (
            "v2-host-v2-relay",
            RelayHandshakePolicy::default(),
            RelayHandshakePolicy::default(),
            true,
            true,
        ),
    ] {
        let (owner, node_id, relay, authority, endpoint, leases, lease_tx, shutdown, server) =
            start_handshake_fixture(server_policy).await;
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
                            media_stream_id: format!("stream-{label}"),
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
        let host = spawn_with_policy(
            endpoint,
            RelayTlsTrust::default(),
            leases,
            host_router,
            None,
            host_policy,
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
                    Err(err) => panic!("{label} unexpected relay error: {err:?}"),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK, "{label}");

        let recorded = authority.registrations.lock().await;
        assert_eq!(
            !recorded.is_empty(),
            expect_route_reg,
            "{label}: route_registration expectation"
        );
        assert_eq!(
            seen_preview_origin.lock().await.is_some(),
            expect_preview_origin,
            "{label}: preview_origin expectation"
        );

        drop(recorded);
        stop.cancel();
        let _ = host.await;
        let _ = lease_tx.send(None);
        shutdown.cancel();
        let _ = server.await;
    }
}

#[tokio::test]
async fn handshake_version_and_capability_mismatch_are_non_retryable_and_never_expose_tokens() {
    let secret_token = "super-secret-lease-token-never-expose";

    // Case 1: Server sends RelayToHost::Error for unsupported version (no reconnect loop).
    for (case, server_response) in [
        (
            "unsupported-version",
            RelayToHost::Error {
                error: talos_error::TalosError::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "Unsupported relay protocol version: relay supports 9..=10, host supports {RELAY_MIN_VERSION}..={RELAY_VERSION}."
                    ),
                )
                .to_api_error(),
            },
        ),
        (
            "missing-required-capability",
            RelayToHost::Error {
                error: talos_error::TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Relay host is missing required capabilities: [ResponseRouteRegistration].",
                )
                .to_api_error(),
            },
        ),
        (
            "v1-ready-rejected-by-host-requiring-capability",
            RelayToHost::Ready {
                version: 1,
                agreed_capabilities: BTreeSet::new(),
            },
        ),
    ] {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = attempts.clone();
        let reply_json = serde_json::to_string(&server_response).unwrap();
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

        let mut host_policy = RelayHandshakePolicy::default();
        if case == "v1-ready-rejected-by-host-requiring-capability" {
            host_policy
                .required_capabilities
                .insert(RelayCapability::ResponseRouteRegistration);
        }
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
        let handle = spawn_with_policy(
            endpoint,
            RelayTlsTrust::default(),
            leases,
            Router::new(),
            None,
            host_policy,
            Some(failure_tx),
            stop.clone(),
        );

        // Task must exit on its own without entering a reconnect loop!
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("fatal handshake mismatch must exit without reconnecting")
            .unwrap();
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "{case}: must attempt handshake once without reconnect loop"
        );
        let reported = failure_rx.borrow().clone().expect("diagnostic failure recorded");
        assert_eq!(reported.code, ErrorCode::InvalidRequest);
        assert!(!reported.message.contains(secret_token));

        stop.cancel();
        shutdown.cancel();
        let _ = srv.await;
    }
}
