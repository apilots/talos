use super::*;
use agent_protocol::{CreateNodeRequest, Deployment, NodeAuth, RegisterParams};
use axum::{
    body::{to_bytes, Body},
    http::Request,
    routing::post,
};
use talos_auth::Actor;
use talos_control_plane::AgentNodeService;
use talos_storage::SqliteStorage;
use talos_store::node::DatabaseAgentNodeStore;
use tokio_util::sync::CancellationToken;

struct TestRelayFixture {
    _home: tempfile::TempDir,
    owner: Actor,
    node_id: String,
    relay: talos_relay_server::RelayServer,
    endpoint: String,
    lease_tx: watch::Sender<Option<AgentNodeLeaseUpdate>>,
    leases: watch::Receiver<Option<AgentNodeLeaseUpdate>>,
    shutdown: CancellationToken,
    server: JoinHandle<()>,
}

impl TestRelayFixture {
    async fn start(owner_id: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let storage = SqliteStorage::new(home.path().join("directory.db").to_str().unwrap())
            .await
            .unwrap();
        let migrations = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../conf/migrations/sqlite");
        talos_store::migration::run_migrations(storage.pool(), &migrations)
            .await
            .unwrap();
        let nodes = AgentNodeService::new(Arc::new(DatabaseAgentNodeStore::new(&storage)));
        let owner = Actor::regular(owner_id);
        let now = chrono::Utc::now().timestamp();
        let created = nodes
            .create_node(
                &owner,
                CreateNodeRequest {
                    display_name: "Personal".into(),
                    endpoint: None,
                    owner_user_id: None,
                    credential_expires_at: now + 3600,
                },
            )
            .await
            .unwrap();
        let credential = NodeAuth {
            node_id: created.credential.node_id,
            token: created.credential.token,
        };
        let principal = nodes.authenticate_registration(&credential).await.unwrap();
        let registration = nodes
            .register(
                &principal,
                RegisterParams {
                    node_type: talos_types::NodeType::Personal,
                    deployments: vec![Deployment {
                        agent_id: "default".into(),
                    }],
                    system_info: None,
                },
            )
            .await
            .unwrap();
        let relay = talos_relay_server::RelayServer::new(Arc::new(
            crate::server_product_routing::ControlPlaneRelayAuthority(nodes),
        ));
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
        let (lease_tx, leases) = watch::channel(Some(AgentNodeLeaseUpdate {
            auth: NodeAuth {
                node_id: credential.node_id.clone(),
                token: registration.lease_token,
            },
            owner_user_id: owner.user_id.clone(),
            validity: registration.validity,
            deadline: tokio::time::Instant::now() + Duration::from_secs(300),
        }));
        Self {
            _home: home,
            owner,
            node_id: credential.node_id,
            relay,
            endpoint,
            lease_tx,
            leases,
            shutdown,
            server,
        }
    }

    async fn stop(self, host: JoinHandle<()>) {
        self.lease_tx.send(None).unwrap();
        host.abort();
        self.shutdown.cancel();
        self.server.await.unwrap();
    }
}

#[tokio::test]
async fn outbound_host_dispatches_the_existing_router_and_streams_both_windows() {
    let fixture = TestRelayFixture::start("relay-host-owner").await;
    let host_router = Router::new().route(
        "/same-api",
        post(|request: Request<Body>| async {
            let bytes = to_bytes(request.into_body(), 2 * 1024 * 1024)
                .await
                .unwrap();
            ([("x-existing-api", "local")], bytes)
        }),
    );
    let host = spawn(
        fixture.endpoint.clone(),
        AgentTlsTrust::SystemRoots,
        "host".into(),
        fixture.leases.clone(),
        host_router,
    );
    let payload = vec![b'x'; talos_app_protocol::relay::RELAY_CHUNK_BYTES * 12 + 19];
    let response = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let result = fixture
                .relay
                .forward(
                    &fixture.owner,
                    &fixture.node_id,
                    Request::builder()
                        .method("POST")
                        .uri("/same-api")
                        .body(Body::from(payload.clone()))
                        .unwrap(),
                )
                .await;
            match result {
                Ok(response) => break response,
                Err(error) if error.is_code(ErrorCode::ServiceUnavailable) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(error) => panic!("Unexpected relay error: {:?}", error.error_code()),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(response.headers()["x-existing-api"], "local");
    assert_eq!(
        to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap(),
        payload
    );
    fixture.stop(host).await;
}

#[tokio::test]
async fn aborting_host_delivery_cancels_all_child_stream_scopes() {
    let token = CancellationToken::new();
    let seen = token.clone();
    let task = tokio::spawn(async move {
        let _guard = ConnectionLifetime(token);
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await;
    task.abort();
    let _ = task.await;
    assert!(seen.is_cancelled());
}

#[test]
fn product_endpoint_requires_verified_tls_outside_loopback() {
    assert_eq!(
        product_endpoint("https://talos.example").unwrap(),
        "https://talos.example/talos/product/connect"
    );
    assert!(product_endpoint("http://127.0.0.1:8080").is_ok());
    assert!(product_endpoint("http://[::1]:8080").is_ok());
    for endpoint in [
        "http://talos.example",
        "https://user:password@talos.example",
        "https://talos.example?token=secret",
        "https://talos.example#fragment",
    ] {
        assert!(product_endpoint(endpoint)
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
}

#[tokio::test]
async fn host_rejects_delegated_identity_outside_its_current_lease_owner() {
    use talos_app_protocol::relay::{RelayLane, RelayRequestHead, RelayRequestIdentity};
    let (connection, _outgoing) = Connection::new("lease-owner".into(), "personal-host".into());
    let result = request::dispatch(
        &connection,
        &Router::new(),
        None,
        RelayToHost::Request {
            head: RelayRequestHead {
                stream_id: 1,
                identity: RelayRequestIdentity(talos_auth::Actor::regular("another-account")),
                method: "GET".into(),
                path_and_query: "/v1/files".into(),
                headers: vec![],
                lane: RelayLane::Interactive,
                callback_origin: None,
            },
        },
    )
    .await;
    assert!(result.unwrap_err().is_code(ErrorCode::PermissionDenied));
    assert!(connection.streams.lock().await.is_empty());
}

#[tokio::test]
async fn host_rejects_media_open_when_unconfigured_or_unowned() {
    use talos_app_protocol::relay::{RelayMediaKind, RelayMediaOpen, RelayRequestIdentity};

    let (connection, mut receivers) = Connection::new("lease-owner".into(), "personal-host".into());
    let wrong_owner = request::dispatch(
        &connection,
        &Router::new(),
        None,
        RelayToHost::MediaOpen {
            open: RelayMediaOpen {
                stream_id: 1,
                identity: RelayRequestIdentity(Actor::regular("another-account")),
                media_stream_id: "media-1".into(),
                ticket: "ticket-1".into(),
                kind: RelayMediaKind::Desktop,
            },
        },
    )
    .await;
    assert!(wrong_owner
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(connection.streams.lock().await.is_empty());

    request::dispatch(
        &connection,
        &Router::new(),
        None,
        RelayToHost::MediaOpen {
            open: RelayMediaOpen {
                stream_id: 2,
                identity: RelayRequestIdentity(Actor::regular("lease-owner")),
                media_stream_id: "media-2".into(),
                ticket: "ticket-2".into(),
                kind: RelayMediaKind::Desktop,
            },
        },
    )
    .await
    .unwrap();
    assert!(connection.streams.lock().await.is_empty());
    let mut position = 0;
    let frame = receivers.next(&mut position).await.unwrap();
    assert!(matches!(
        frame,
        HostToRelay::Failure {
            stream_id: 2,
            ref error,
        } if error.code == ErrorCode::ServiceUnavailable
    ));
}

#[tokio::test]
async fn outbound_host_media_stream_echoes_bidirectional_chunks_beyond_window() {
    use talos_app_protocol::relay::{RelayMediaKind, RELAY_CHUNK_BYTES, RELAY_WINDOW_FRAMES};

    let fixture = TestRelayFixture::start("relay-media-owner").await;
    let expected_owner = fixture.owner.user_id.clone();
    let media_handler: RelayMediaHandler = Arc::new(move |open, mut channel| {
        let expected_owner = expected_owner.clone();
        Box::pin(async move {
            assert_eq!(open.identity.0.user_id, expected_owner);
            assert_eq!(open.media_stream_id, "desktop-stream-1");
            assert_eq!(open.kind, RelayMediaKind::Desktop);
            if open.ticket != "media-ticket-1" {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Invalid desktop media ticket.",
                ));
            }
            channel.accept();
            while let Some(chunk) = channel.rx.recv().await {
                let bytes = chunk?;
                if channel.tx.send(bytes.to_vec()).await.is_err() {
                    break;
                }
            }
            Ok(())
        })
    });
    let host = spawn_with_media(
        fixture.endpoint.clone(),
        AgentTlsTrust::SystemRoots,
        "host".into(),
        fixture.leases.clone(),
        Router::new(),
        Some(media_handler),
    );
    let mut media = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let result = fixture
                .relay
                .open_media(
                    &fixture.owner,
                    &fixture.node_id,
                    "desktop-stream-1".into(),
                    "media-ticket-1".into(),
                    RelayMediaKind::Desktop,
                )
                .await;
            match result {
                Ok(stream) => break stream,
                Err(error) if error.is_code(ErrorCode::ServiceUnavailable) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(error) => panic!("Unexpected relay media error: {:?}", error.error_code()),
            }
        }
    })
    .await
    .unwrap();

    let total_chunks = RELAY_WINDOW_FRAMES + 5;
    let mut expected_bytes = Vec::new();
    let mut frames = Vec::new();
    for idx in 1..=total_chunks {
        let frame = vec![idx as u8; 1024];
        expected_bytes.extend_from_slice(&frame);
        frames.push(frame);
    }
    let oversized = vec![0x5A; RELAY_CHUNK_BYTES + 321];
    expected_bytes.extend_from_slice(&oversized);
    frames.push(oversized);

    let tx = media.tx;
    let sender = tokio::spawn(async move {
        for frame in frames {
            tx.send(frame).await.unwrap();
        }
    });

    let mut received_bytes = Vec::new();
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(10), media.rx.recv())
        .await
        .unwrap()
    {
        received_bytes.extend_from_slice(&chunk.unwrap());
    }
    sender.await.unwrap();
    assert_eq!(received_bytes, expected_bytes);

    let rejected = fixture
        .relay
        .open_media(
            &fixture.owner,
            &fixture.node_id,
            "desktop-stream-1".into(),
            "wrong-ticket".into(),
            RelayMediaKind::Desktop,
        )
        .await;
    assert!(
        rejected
            .err()
            .is_some_and(|error| error.is_code(ErrorCode::PermissionDenied)),
        "expected invalid ticket to be rejected before MediaReady"
    );

    fixture.stop(host).await;
}
