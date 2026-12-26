use super::*;
#[path = "handshake_tests.rs"]
mod handshake_tests;
use axum::{
    body::{to_bytes, Body},
    http::Request,
    routing::post,
};
use talos_auth::Actor;
use talos_connections::{run_migrations, ConnectionsDirectory, ConnectionsStore};
use talos_storage::SqliteStorage;
use talos_types::{ConnectionAuth, ConnectionRegisterRequest, CreateNodeRequest};
use tokio_util::sync::CancellationToken;

struct TestRelayFixture {
    owner: Actor,
    node_id: String,
    relay: talos_relay_server::RelayServer,
    endpoint: String,
    lease_tx: watch::Sender<Option<ConnectionLeaseUpdate>>,
    leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    shutdown: CancellationToken,
    server: JoinHandle<()>,
}

impl TestRelayFixture {
    async fn start(owner_id: &str) -> Self {
        let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap();
        run_migrations(storage.pool()).await.unwrap();
        let presence = talos_relay_server::RelayPresence::new();
        let directory = Arc::new(ConnectionsDirectory::new(
            ConnectionsStore::new(storage.pool().clone()),
            presence.clone(),
        ));
        let owner = Actor::regular(owner_id);
        let now = chrono::Utc::now().timestamp();
        let created = directory
            .create_computer(
                &owner,
                CreateNodeRequest {
                    display_name: "Personal".into(),
                    owner_user_id: None,
                    credential_expires_at: now + 3600,
                },
            )
            .await
            .unwrap();
        let credential = ConnectionAuth {
            node_id: created.credential.node_id,
            token: created.credential.token,
        };
        let registration = directory
            .register(&credential, ConnectionRegisterRequest { system_info: None })
            .await
            .unwrap();
        let relay = talos_relay_server::RelayServer::with_presence(directory, presence);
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
        Self {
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
    let stop = CancellationToken::new();
    let host = spawn(
        fixture.endpoint.clone(),
        RelayTlsTrust::default(),
        fixture.leases.clone(),
        host_router,
        stop.clone(),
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
    stop.cancel();
    fixture.stop(host).await;
}

#[tokio::test]
async fn aborting_host_delivery_cancels_all_child_stream_scopes() {
    let (connection, _outgoing) = Connection::new(
        "lease-owner".into(),
        "personal-host".into(),
        Router::new(),
        None,
    );
    let guard = connection.cancel_on_drop();
    let task = tokio::spawn(async move {
        let _guard = guard;
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await;
    task.abort();
    let _ = task.await;
    tokio::time::timeout(Duration::from_secs(1), connection.cancelled())
        .await
        .unwrap();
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
    let stop = CancellationToken::new();
    let host = spawn_with_media(
        fixture.endpoint.clone(),
        RelayTlsTrust::default(),
        fixture.leases.clone(),
        Router::new(),
        Some(media_handler),
        stop.clone(),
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

    stop.cancel();
    fixture.stop(host).await;
}
