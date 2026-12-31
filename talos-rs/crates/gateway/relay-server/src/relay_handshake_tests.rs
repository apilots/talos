use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use talos_app_protocol::relay::{RelayCallbackOrigin, RelayRouteRegistration, RELAY_VERSION};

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
    fn admit_delivery(
        &self,
        actor: &Actor,
        computer_id: &str,
        principal: &RelayLeasePrincipal,
    ) -> TalosResult<talos_app_protocol::relay::RelayRequestIdentity> {
        self.inner.admit_delivery(actor, computer_id, principal)
    }
    fn capability_actor(
        &self,
        computer_id: &str,
        principal: RelayLeasePrincipal,
    ) -> TalosResult<Actor> {
        self.inner.capability_actor(computer_id, principal)
    }
    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        self.inner.revalidate_connection(auth).await
    }
    async fn authenticate_lease(&self, auth: &ConnectionAuth) -> TalosResult<RelayLeasePrincipal> {
        self.inner.authenticate_lease(auth).await
    }

    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync> {
        self.inner.lock_lifecycle(node_id).await
    }

    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()> {
        self.inner.authorize_target(actor, computer_id).await
    }

    fn validate_response_route(
        &self,
        request_path: &str,
        has_callback_origin: bool,
        registration: Option<&RelayRouteRegistration>,
    ) -> TalosResult<()> {
        match request_path {
            "/v1/desktop/open" => match registration {
                Some(RelayRouteRegistration::DesktopMedia { .. }) => Ok(()),
                _ => Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Response requires route registration.",
                )),
            },
            "/v1/mcp/servers/auth/start" if has_callback_origin => match registration {
                Some(RelayRouteRegistration::McpOAuthCallback { .. }) => Ok(()),
                _ => Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Response requires callback route registration.",
                )),
            },
            _ => Ok(()),
        }
    }

    async fn register_response_route(
        &self,
        actor: &Actor,
        auth: &ConnectionAuth,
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
            auth.node_id.clone(),
            registration.clone(),
        ));
        Ok(())
    }
}

async fn start_server() -> (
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
    let relay = RelayServer::new(authority.clone());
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
async fn handshake_accepts_single_relay_version_and_rejects_mismatches_without_leaking_tokens() {
    let (_relay, _auth_state, auth, endpoint, shutdown) = start_server().await;

    // 1. Wrong version (e.g. 2 or 0) fails with diagnostic Error and never leaks auth.token.
    for bad_version in [0_u16, 2_u16, 9_u16] {
        let (mut bad_ver, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
        let bad_hello = serde_json::json!({
            "type": "hello",
            "data": {
                "version": bad_version,
                "host_id": "bad-ver-host",
                "auth": {
                    "nodeId": auth.node_id,
                    "token": auth.token,
                }
            }
        });
        bad_ver
            .send(Message::Text(bad_hello.to_string().into()))
            .await
            .unwrap();
        let RelayToHost::Error { error } = next(&mut bad_ver).await else {
            panic!("expected RelayToHost::Error for unsupported version {bad_version}");
        };
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(error.message.contains("Unsupported product relay version"));
        assert!(!error.message.contains(&auth.token));
    }

    // 2. Malformed / legacy negotiation fields fail with diagnostic Error and no token leak.
    let (mut bad_legacy, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    let legacy_hello = serde_json::json!({
        "type": "hello",
        "data": {
            "version": RELAY_VERSION,
            "minVersion": 1,
            "host_id": "legacy-host",
            "auth": {
                "nodeId": auth.node_id,
                "token": auth.token,
            }
        }
    });
    bad_legacy
        .send(Message::Text(legacy_hello.to_string().into()))
        .await
        .unwrap();
    let RelayToHost::Error { error } = next(&mut bad_legacy).await else {
        panic!("expected RelayToHost::Error for malformed hello");
    };
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(!error.message.contains(&auth.token));

    // 3. Valid single-version Host succeeds with Ready { version: RELAY_VERSION }.
    let (mut ok_sock, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(&mut ok_sock, HostToRelay::hello("host", auth)).await;
    let RelayToHost::Ready { version } = next(&mut ok_sock).await else {
        panic!("expected Ready");
    };
    assert_eq!(version, RELAY_VERSION);
    shutdown.cancel();
}

#[tokio::test]
async fn route_registration_failure_and_missing_required_route_abort_before_2xx_is_released() {
    let (relay, authority, auth, endpoint, shutdown) = start_server().await;
    let (mut host, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(&mut host, HostToRelay::hello("host", auth.clone())).await;
    assert!(matches!(next(&mut host).await, RelayToHost::Ready { .. }));

    // 1. Rejection by authority aborts before 2xx.
    authority.reject_next.store(true, Ordering::Release);
    let owner = Actor::regular("alice");
    let computer = auth.node_id.clone();
    let relay_clone = relay.clone();
    let owner_clone = owner.clone();
    let computer_clone = computer.clone();
    let req_task = tokio::spawn(async move {
        relay_clone
            .forward(
                &owner_clone,
                &computer_clone,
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
    loop {
        if matches!(next(&mut host).await, RelayToHost::Cancel { stream_id } if stream_id == id) {
            break;
        }
    }

    // 2. Host returning 200 on /v1/desktop/open without route_registration fails closed before 2xx.
    authority.reject_next.store(false, Ordering::Release);
    let relay_clone = relay.clone();
    let owner_clone = owner.clone();
    let computer_clone = computer.clone();
    let missing_desktop = tokio::spawn(async move {
        relay_clone
            .forward(
                &owner_clone,
                &computer_clone,
                Request::builder()
                    .method("POST")
                    .uri("/v1/desktop/open")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
    });
    let desktop_id = next_request(&mut host).await;
    send(
        &mut host,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: desktop_id,
                status: 200,
                headers: vec![],
                route_registration: None,
            },
        },
    )
    .await;
    let err = missing_desktop.await.unwrap().unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::InvalidRequest);
    loop {
        if matches!(next(&mut host).await, RelayToHost::Cancel { stream_id } if stream_id == desktop_id)
        {
            break;
        }
    }

    // 3. Host returning 200 on public /v1/mcp/servers/auth/start without route_registration fails closed.
    let missing_oauth = tokio::spawn(async move {
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/mcp/servers/auth/start")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(RelayCallbackOrigin("https://cloud.example.test".into()));
        relay.forward(&owner, &computer, req).await
    });
    let oauth_id = next_request(&mut host).await;
    send(
        &mut host,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: oauth_id,
                status: 200,
                headers: vec![],
                route_registration: None,
            },
        },
    )
    .await;
    let err = missing_oauth.await.unwrap().unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::InvalidRequest);
    loop {
        if matches!(next(&mut host).await, RelayToHost::Cancel { stream_id } if stream_id == oauth_id)
        {
            break;
        }
    }

    shutdown.cancel();
}
