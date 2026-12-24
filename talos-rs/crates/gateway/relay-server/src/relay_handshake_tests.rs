use super::*;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use talos_app_protocol::relay::{
    RelayCapability, RelayHandshakePolicy, RelayRouteRegistration, RELAY_MIN_VERSION, RELAY_VERSION,
};

struct RouteRecordingAuthority {
    inner: TestRelayAuthority,
    registrations: Mutex<Vec<(String, String, RelayRouteRegistration)>>,
    reject_next: AtomicBool,
}

impl Default for RouteRecordingAuthority {
    fn default() -> Self {
        Self {
            inner: TestRelayAuthority::default(),
            registrations: Mutex::new(Vec::new()),
            reject_next: AtomicBool::new(false),
        }
    }
}

#[async_trait::async_trait]
impl RelayAuthority for RouteRecordingAuthority {
    async fn authenticate_lease(&self, auth: &ConnectionAuth) -> TalosResult<RelayLeasePrincipal> {
        self.inner.authenticate_lease(auth).await
    }

    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync> {
        self.inner.lock_lifecycle(node_id).await
    }

    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()> {
        self.inner.authorize_target(actor, computer_id).await
    }

    async fn register_response_route(
        &self,
        actor: &Actor,
        computer_id: &str,
        registration: &RelayRouteRegistration,
    ) -> TalosResult<()> {
        if self.reject_next.load(Ordering::Acquire) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Transient route quota exhausted.",
            ));
        }
        self.registrations.lock().await.push((
            actor.user_id.clone(),
            computer_id.to_owned(),
            registration.clone(),
        ));
        Ok(())
    }
}

async fn start_server_with_policy(
    policy: RelayHandshakePolicy,
) -> (
    RelayServer,
    Arc<RouteRecordingAuthority>,
    ConnectionAuth,
    String,
    CancellationToken,
) {
    let authority = Arc::new(RouteRecordingAuthority::default());
    let auth = authority
        .inner
        .register("alice", RuntimePolicy::PersonalDesktop)
        .await;
    let relay = RelayServer::new(authority.clone()).with_handshake_policy(policy);
    let shutdown = CancellationToken::new();
    let router = relay.routes(shutdown.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let ending = shutdown.clone();
    tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(ending.cancelled_owned())
            .await
            .unwrap();
    });
    (
        relay,
        authority,
        auth,
        format!("ws://{address}/talos/product/connect"),
        shutdown,
    )
}

#[tokio::test]
async fn v1_host_and_v2_relay_negotiate_v1_without_route_registration_capability() {
    let (_relay, _auth_state, auth, endpoint, shutdown) =
        start_server_with_policy(RelayHandshakePolicy::default()).await;
    let (mut socket, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();

    // Exact legacy v1 wire JSON without min_version/supported_capabilities/required_capabilities.
    let legacy_hello = serde_json::json!({
        "type": "hello",
        "data": {
            "version": RELAY_MIN_VERSION,
            "host_id": "legacy-v1-host",
            "auth": {
                "nodeId": auth.node_id,
                "token": auth.token,
            }
        }
    });
    socket
        .send(Message::Text(legacy_hello.to_string().into()))
        .await
        .unwrap();
    let ready = next(&mut socket).await;
    let RelayToHost::Ready {
        version,
        agreed_capabilities,
    } = ready
    else {
        panic!("expected Ready");
    };
    assert_eq!(version, 1);
    assert!(agreed_capabilities.is_empty());
    shutdown.cancel();
}

#[tokio::test]
async fn v2_host_and_v2_relay_negotiate_route_registration_and_reject_mismatches_without_leaking_tokens(
) {
    let mut required_policy = RelayHandshakePolicy::default();
    required_policy
        .required_capabilities
        .insert(RelayCapability::ResponseRouteRegistration);

    let (_relay, _auth_state, auth, endpoint, shutdown) =
        start_server_with_policy(required_policy).await;

    // 1. Disjoint version fails with diagnostic Error and never leaks auth.token.
    let (mut bad_ver, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    let bad_policy = RelayHandshakePolicy {
        min_version: 9,
        max_version: 10,
        supported_capabilities: BTreeSet::new(),
        required_capabilities: BTreeSet::new(),
    };
    send(
        &mut bad_ver,
        HostToRelay::hello_with_policy("future-host", auth.clone(), &bad_policy),
    )
    .await;
    let RelayToHost::Error { error } = next(&mut bad_ver).await else {
        panic!("expected RelayToHost::Error for unsupported version");
    };
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(error.message.contains("Unsupported relay protocol version"));
    assert!(!error.message.contains(&auth.token));

    // 2. Missing server-required capability fails with diagnostic Error and no token leak.
    let (mut bad_cap, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(&mut bad_cap, HostToRelay::hello_v1("v1-host", auth.clone())).await;
    let RelayToHost::Error { error } = next(&mut bad_cap).await else {
        panic!("expected RelayToHost::Error for missing required capability");
    };
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(error.message.contains("missing required capabilities"));
    assert!(!error.message.contains(&auth.token));

    // 3. Compatible v2 Host succeeds with negotiated capability.
    let (mut ok_sock, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(&mut ok_sock, HostToRelay::hello("v2-host", auth)).await;
    let RelayToHost::Ready {
        version,
        agreed_capabilities,
    } = next(&mut ok_sock).await
    else {
        panic!("expected Ready");
    };
    assert_eq!(version, RELAY_VERSION);
    assert!(agreed_capabilities.contains(&RelayCapability::ResponseRouteRegistration));
    shutdown.cancel();
}

#[tokio::test]
async fn route_registration_failure_aborts_response_before_2xx_is_released() {
    let (relay, authority, auth, endpoint, shutdown) =
        start_server_with_policy(RelayHandshakePolicy::default()).await;
    let (mut host, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(&mut host, HostToRelay::hello("v2-host", auth.clone())).await;
    assert!(matches!(next(&mut host).await, RelayToHost::Ready { .. }));

    authority.reject_next.store(true, Ordering::Release);
    let owner = Actor::regular("alice");
    let computer = auth.node_id.clone();
    let req_task = tokio::spawn(async move {
        relay
            .forward(
                &owner,
                &computer,
                Request::builder()
                    .method("POST")
                    .uri("/v1/desktop/open")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
    });

    let id = next_request(&mut host).await;
    let reg = RelayRouteRegistration::DesktopMedia {
        ticket_digest: "a".repeat(64),
        media_stream_id: "stream-1".into(),
        expires_at: 2_000_000_000,
    };
    send(
        &mut host,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: id,
                status: 200,
                headers: vec![],
                route_registration: Some(reg),
            },
        },
    )
    .await;

    let err = req_task.await.unwrap().unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);
    assert!(authority.registrations.lock().await.is_empty());

    // Host receives Cancel because registration failed before releasing 2xx.
    loop {
        if matches!(next(&mut host).await, RelayToHost::Cancel { stream_id } if stream_id == id) {
            break;
        }
    }
    shutdown.cancel();
}
