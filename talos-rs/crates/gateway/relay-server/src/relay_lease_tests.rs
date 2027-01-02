use super::*;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

impl TestRelayAuthority {
    async fn renew_deadline(&self, auth: &ConnectionAuth, ttl: Duration) -> TalosResult<()> {
        let nodes = self.nodes.read().await;
        let node = nodes.get(&auth.node_id).ok_or_else(|| {
            TalosError::new(ErrorCode::Unauthenticated, "Unknown computer lease.")
        })?;
        if node.lease_token.as_deref() != Some(auth.token.as_str())
            || node.cancellation.is_cancelled()
        {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Invalid or revoked computer lease.",
            ));
        }
        node.deadline_tx
            .send_replace(tokio::time::Instant::now() + ttl);
        Ok(())
    }

    async fn replace_lease(&self, node_id: &str, ttl: Duration) -> ConnectionAuth {
        let token = format!("lease-{}", uuid::Uuid::new_v4());
        let (deadline_tx, _) = tokio::sync::watch::channel(tokio::time::Instant::now() + ttl);
        let mut nodes = self.nodes.write().await;
        let existing = nodes.get_mut(node_id).expect("existing node");
        existing.cancellation.cancel();
        existing.lease_token = Some(token.clone());
        existing.cancellation = CancellationToken::new();
        existing.deadline_tx = deadline_tx;
        ConnectionAuth {
            node_id: node_id.to_owned(),
            token,
        }
    }
}

async fn start_relay_with_ttl(
    ttl: Duration,
    validation_interval: Duration,
) -> (Fixture, RelayPresence) {
    let authority = Arc::new(TestRelayAuthority::default());
    let owner = Actor::regular("alice");
    let auth = authority
        .register_with_ttl(&owner.user_id, RuntimePolicy::PersonalDesktop, ttl)
        .await;
    let presence = RelayPresence::new();
    let relay = RelayServer::with_presence(authority.clone(), presence.clone())
        .with_validation_interval(validation_interval);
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
        Fixture {
            relay,
            authority,
            auth,
            owner,
            endpoint: format!("ws://{address}/talos/product/connect"),
            shutdown,
        },
        presence,
    )
}

#[test]
fn default_fallback_validation_interval_is_30_seconds() {
    assert_eq!(
        RelayServer::default_validation_interval(),
        Duration::from_secs(30)
    );
    let relay = RelayServer::new(Arc::new(TestRelayAuthority::default()));
    assert_eq!(relay.validation_interval(), Duration::from_secs(30));
}

#[tokio::test]
async fn expired_lease_terminates_socket_promptly_without_waiting_for_30s_poll() {
    let (fx, presence) =
        start_relay_with_ttl(Duration::from_millis(160), Duration::from_secs(30)).await;
    let mut host = fx.host().await;
    assert!(fx.relay.is_connected(&fx.auth.node_id).await);
    assert!(presence.is_connected(&fx.auth.node_id));

    let started = tokio::time::Instant::now();
    tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            if !fx.relay.is_connected(&fx.auth.node_id).await
                && !presence.is_connected(&fx.auth.node_id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("socket should terminate on deadline expiry without waiting 30s");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(host.next().await.is_none() || matches!(host.next().await, None | Some(Ok(_))));
}

#[tokio::test]
async fn renewal_extends_live_socket_deadline_without_reconnecting() {
    let (fx, _presence) =
        start_relay_with_ttl(Duration::from_millis(220), Duration::from_secs(30)).await;
    let mut host = fx.host().await;

    tokio::time::sleep(Duration::from_millis(80)).await;
    fx.authority
        .renew_deadline(&fx.auth, Duration::from_secs(5))
        .await
        .unwrap();

    // Sleep well past the original 220ms deadline.
    tokio::time::sleep(Duration::from_millis(260)).await;
    assert!(fx.relay.is_connected(&fx.auth.node_id).await);

    let pending = fx.request("/v1/sessions", Body::empty());
    let frame = tokio::time::timeout(Duration::from_secs(2), next(&mut host))
        .await
        .unwrap();
    let RelayToHost::RequestHead { head } = frame else {
        panic!("expected forwarded request");
    };
    send(
        &mut host,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: head.stream_id,
                status: 200,
                headers: vec![],
                route_registration: None,
            },
        },
    )
    .await;
    send(
        &mut host,
        HostToRelay::End {
            stream_id: head.stream_id,
        },
    )
    .await;
    let response = pending.await.unwrap().unwrap();
    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn replacing_and_closing_older_socket_preserves_replacement_presence_and_drops_cleanly() {
    let (fx, presence) =
        start_relay_with_ttl(Duration::from_secs(90), Duration::from_secs(30)).await;
    let mut old_host = fx.host().await;
    assert!(presence.is_connected(&fx.auth.node_id));

    let new_auth = fx
        .authority
        .replace_lease(&fx.auth.node_id, Duration::from_secs(90))
        .await;
    let (mut new_host, _) = tokio_tungstenite::connect_async(&fx.endpoint)
        .await
        .unwrap();
    send(&mut new_host, HostToRelay::hello("host-2", new_auth)).await;
    assert!(matches!(
        next(&mut new_host).await,
        RelayToHost::Ready {
            version: RELAY_VERSION,
            ..
        }
    ));

    // Close the older replaced socket explicitly and verify presence stays true for the replacement.
    let _ = old_host.close(None).await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(presence.is_connected(&fx.auth.node_id));
    assert!(fx.relay.is_connected(&fx.auth.node_id).await);

    // Close replacement socket -> presence clears.
    let _ = new_host.close(None).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !presence.is_connected(&fx.auth.node_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let weak_inner = fx.relay.downgrade_inner();
    drop(fx);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if weak_inner.upgrade().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn host_wss_rejects_unexpected_browser_origin_while_allowing_native_without_origin() {
    let (fx, _presence) =
        start_relay_with_ttl(Duration::from_secs(90), Duration::from_secs(30)).await;

    let mut bad_req = fx.endpoint.as_str().into_client_request().unwrap();
    bad_req
        .headers_mut()
        .insert("Origin", "https://evil.example".parse().unwrap());
    let err = tokio_tungstenite::connect_async(bad_req)
        .await
        .expect_err("browser origin on host WSS must be rejected");
    let tokio_tungstenite::tungstenite::Error::Http(resp) = err else {
        panic!("expected HTTP 403 rejection, got {err:?}");
    };
    assert_eq!(resp.status(), axum::http::StatusCode::FORBIDDEN);

    let host = fx.host().await;
    assert!(fx.relay.is_connected(&fx.auth.node_id).await);
    drop(host);
}

struct SlowRevalidationAuthority {
    inner: TestRelayAuthority,
    block_fallback: std::sync::atomic::AtomicBool,
    blocked_token: Mutex<Option<String>>,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl SlowRevalidationAuthority {
    fn new() -> Self {
        Self {
            inner: TestRelayAuthority::default(),
            block_fallback: std::sync::atomic::AtomicBool::new(false),
            blocked_token: Mutex::new(None),
            started: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        }
    }
}

#[async_trait::async_trait]
impl RelayAuthority for SlowRevalidationAuthority {
    fn admit_delivery(
        &self,
        actor: &Actor,
        computer_id: &str,
        principal: &RelayLeasePrincipal,
    ) -> TalosResult<talos_app_protocol::relay::RelayRequestIdentity> {
        self.inner.admit_delivery(actor, computer_id, principal)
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

    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        if self
            .block_fallback
            .load(std::sync::atomic::Ordering::Acquire)
        {
            let should_block = {
                let target = self.blocked_token.lock().await;
                target.as_deref().is_none_or(|t| t == auth.token)
            };
            if should_block {
                self.started.notify_one();
                self.release.notified().await;
            }
        }
        self.inner.revalidate_connection(auth).await
    }
}

#[tokio::test]
async fn blocked_fallback_revalidation_does_not_delay_expiry_of_socket_or_active_streams() {
    let authority = Arc::new(SlowRevalidationAuthority::new());
    let owner = Actor::regular("alice");
    let auth = authority
        .inner
        .register_with_ttl(
            &owner.user_id,
            RuntimePolicy::PersonalDesktop,
            Duration::from_millis(220),
        )
        .await;
    let presence = RelayPresence::new();
    let relay = RelayServer::with_presence(authority.clone(), presence.clone())
        .with_validation_interval(Duration::from_millis(50));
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

    let endpoint = format!("ws://{address}/talos/product/connect");
    let (mut host, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(&mut host, HostToRelay::hello("host", auth.clone())).await;
    assert!(matches!(
        next(&mut host).await,
        RelayToHost::Ready {
            version: RELAY_VERSION,
            ..
        }
    ));

    // Arm blocking BEFORE the 50ms fallback tick fires, and start an in-flight HTTP request.
    authority
        .block_fallback
        .store(true, std::sync::atomic::Ordering::Release);
    let pending_req = {
        let relay = relay.clone();
        let owner = owner.clone();
        let node_id = auth.node_id.clone();
        tokio::spawn(async move {
            relay
                .forward(
                    &owner,
                    &node_id,
                    Request::builder()
                        .method("POST")
                        .uri("/v1/slow-stream")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
        })
    };
    let _req_id = next_request(&mut host).await;

    // Wait until fallback revalidation is actively blocked in I/O.
    tokio::time::timeout(Duration::from_secs(1), authority.started.notified())
        .await
        .expect("fallback revalidation should start and block");

    // Socket and active stream must expire promptly (~220ms) WITHOUT waiting for `authority.release`.
    let started = tokio::time::Instant::now();
    tokio::time::timeout(Duration::from_millis(650), async {
        loop {
            if !relay.is_connected(&auth.node_id).await && !presence.is_connected(&auth.node_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("blocked fallback DB read must not delay lease expiry");
    assert!(started.elapsed() < Duration::from_millis(650));

    let req_err = tokio::time::timeout(Duration::from_millis(500), pending_req)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(req_err.error_code(), ErrorCode::ServiceUnavailable);

    // Unblock only after verifying expiry already happened.
    authority.release.notify_waiters();
    shutdown.cancel();
}

#[tokio::test]
async fn renewal_committed_when_deadline_and_change_notify_become_ready_together_keeps_socket_alive(
) {
    let authority = Arc::new(TestRelayAuthority::default());
    let owner = Actor::regular("alice");
    let auth = authority
        .register_with_ttl(
            &owner.user_id,
            RuntimePolicy::PersonalDesktop,
            Duration::from_secs(10),
        )
        .await;
    let presence = RelayPresence::new();
    let relay = RelayServer::with_presence(authority.clone(), presence)
        .with_validation_interval(Duration::from_secs(30));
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

    let endpoint = format!("ws://{address}/talos/product/connect");
    let (mut host, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(&mut host, HostToRelay::hello("host", auth.clone())).await;
    assert!(matches!(
        next(&mut host).await,
        RelayToHost::Ready {
            version: RELAY_VERSION,
            ..
        }
    ));

    // Set an already-expired deadline and immediately commit a 10s renewal in the same turn
    // so both `sleep_until` and `deadline_rx.changed()` become ready together.
    {
        let nodes = authority.nodes.read().await;
        let node = nodes.get(&auth.node_id).unwrap();
        node.deadline_tx
            .send_replace(tokio::time::Instant::now() - Duration::from_millis(5));
        node.deadline_tx
            .send_replace(tokio::time::Instant::now() + Duration::from_secs(10));
    }

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(relay.is_connected(&auth.node_id).await);

    let req_task = {
        let relay = relay.clone();
        let owner = owner.clone();
        let node_id = auth.node_id.clone();
        tokio::spawn(async move {
            relay
                .forward(&owner, &node_id, Request::new(Body::empty()))
                .await
        })
    };
    let req_id = next_request(&mut host).await;
    reply(&mut host, req_id, b"alive").await;
    let resp = req_task.await.unwrap().unwrap();
    assert_eq!(resp.status(), 201);
    shutdown.cancel();
}

#[tokio::test]
async fn stale_blocked_revalidation_cannot_revive_old_socket_or_cancel_replacement() {
    let authority = Arc::new(SlowRevalidationAuthority::new());
    let owner = Actor::regular("alice");
    let old_auth = authority
        .inner
        .register_with_ttl(
            &owner.user_id,
            RuntimePolicy::PersonalDesktop,
            Duration::from_secs(90),
        )
        .await;
    *authority.blocked_token.lock().await = Some(old_auth.token.clone());

    let presence = RelayPresence::new();
    let relay = RelayServer::with_presence(authority.clone(), presence.clone())
        .with_validation_interval(Duration::from_millis(50));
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

    let endpoint = format!("ws://{address}/talos/product/connect");
    let (mut old_host, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(
        &mut old_host,
        HostToRelay::hello("old-host", old_auth.clone()),
    )
    .await;
    assert!(matches!(
        next(&mut old_host).await,
        RelayToHost::Ready {
            version: RELAY_VERSION,
            ..
        }
    ));

    // Arm blocking on the old token only, and wait until its fallback validation is paused.
    authority
        .block_fallback
        .store(true, std::sync::atomic::Ordering::Release);
    tokio::time::timeout(Duration::from_secs(1), authority.started.notified())
        .await
        .expect("old lease fallback validation should pause");

    // Replace lease and connect replacement host while old fallback validation is still in flight.
    let new_auth = {
        let token = format!("lease-{}", uuid::Uuid::new_v4());
        let (deadline_tx, _) =
            tokio::sync::watch::channel(tokio::time::Instant::now() + Duration::from_secs(90));
        let mut nodes = authority.inner.nodes.write().await;
        let existing = nodes.get_mut(&old_auth.node_id).unwrap();
        existing.cancellation.cancel();
        existing.lease_token = Some(token.clone());
        existing.cancellation = CancellationToken::new();
        existing.deadline_tx = deadline_tx;
        ConnectionAuth {
            node_id: old_auth.node_id.clone(),
            token,
        }
    };
    let (mut new_host, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    send(
        &mut new_host,
        HostToRelay::hello("new-host", new_auth.clone()),
    )
    .await;
    assert!(matches!(
        next(&mut new_host).await,
        RelayToHost::Ready {
            version: RELAY_VERSION,
            ..
        }
    ));

    // Unblock the stale validation read; it must fail old socket only without touching replacement.
    authority.release.notify_waiters();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(relay.is_connected(&new_auth.node_id).await);
    assert!(presence.is_connected(&new_auth.node_id));

    let req_task = {
        let relay = relay.clone();
        let owner = owner.clone();
        let node_id = new_auth.node_id.clone();
        tokio::spawn(async move {
            relay
                .forward(&owner, &node_id, Request::new(Body::empty()))
                .await
        })
    };
    let req_id = next_request(&mut new_host).await;
    reply(&mut new_host, req_id, b"replacement-ok").await;
    let resp = req_task.await.unwrap().unwrap();
    assert_eq!(resp.status(), 201);
    shutdown.cancel();
}
