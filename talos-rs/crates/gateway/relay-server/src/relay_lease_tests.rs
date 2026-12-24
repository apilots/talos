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
    let RelayToHost::Request { head } = frame else {
        panic!("expected forwarded request");
    };
    send(
        &mut host,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: head.stream_id,
                status: 200,
                headers: vec![],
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
    send(
        &mut new_host,
        HostToRelay::Hello {
            version: RELAY_VERSION,
            host_id: "host-2".into(),
            auth: new_auth,
        },
    )
    .await;
    assert!(matches!(
        next(&mut new_host).await,
        RelayToHost::Ready {
            version: RELAY_VERSION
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
