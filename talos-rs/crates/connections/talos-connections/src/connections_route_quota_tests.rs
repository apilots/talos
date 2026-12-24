use super::*;
use crate::tickets::TicketRouterLimits;
use futures_util::StreamExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use talos_app_protocol::relay::{
    sha256_hex, RelayHeader, RelayResponseHead, RelayRouteRegistration, RELAY_CHUNK_BYTES,
    RELAY_WINDOW_FRAMES,
};
use talos_auth::Actor;

#[test]
fn ticket_router_defaults_preserve_256_cap_and_ttl_ceilings() {
    let desktop = DesktopTicketRouter::new();
    let oauth = OAuthCallbackRouter::new();
    assert_eq!(desktop.limits().max_entries, 256);
    assert_eq!(oauth.limits().max_entries, 256);
    assert!(desktop.limits().max_per_owner > 0);
    assert!(desktop.limits().max_per_computer > 0);
}

#[test]
fn ticket_router_remember_digest_rejects_malformed_expired_and_duplicate_conflicting() {
    let desktop = DesktopTicketRouter::new();
    let oauth = OAuthCallbackRouter::new();
    let future = chrono::Utc::now().timestamp() + 30;
    let past = chrono::Utc::now().timestamp() - 5;

    for bad_digest in ["", "too-short", &"z".repeat(64)] {
        assert_eq!(
            desktop
                .remember_digest("comp-1", "alice", bad_digest, "stream-1", future)
                .unwrap_err()
                .error_code(),
            ErrorCode::InvalidRequest
        );
        assert_eq!(
            oauth
                .remember_digest("comp-1", "alice", bad_digest, future)
                .unwrap_err()
                .error_code(),
            ErrorCode::InvalidRequest
        );
    }

    let valid_digest = sha256_hex(b"secret-1");
    assert_eq!(
        desktop
            .remember_digest("comp-1", "alice", &valid_digest, "stream-1", past)
            .unwrap_err()
            .error_code(),
        ErrorCode::ResourceExpired
    );
    assert_eq!(
        oauth
            .remember_digest("comp-1", "alice", &valid_digest, past)
            .unwrap_err()
            .error_code(),
        ErrorCode::ResourceExpired
    );

    // Duplicate registration (including conflicting computer/owner/stream) must fail.
    desktop
        .remember_digest("comp-1", "alice", &valid_digest, "stream-1", future)
        .unwrap();
    assert_eq!(
        desktop
            .remember_digest("comp-2", "bob", &valid_digest, "stream-2", future)
            .unwrap_err()
            .error_code(),
        ErrorCode::Conflict
    );

    oauth
        .remember_digest("comp-1", "alice", &valid_digest, future)
        .unwrap();
    assert_eq!(
        oauth
            .remember_digest("comp-2", "bob", &valid_digest, future)
            .unwrap_err()
            .error_code(),
        ErrorCode::InvalidRequest
    );
}

#[tokio::test]
async fn ticket_router_enforces_per_owner_and_computer_quotas_without_starving_others_and_releases_expired(
) {
    let limits = TicketRouterLimits {
        max_entries: 6,
        max_per_owner: 2,
        max_per_computer: 2,
    };
    let desktop = DesktopTicketRouter::with_limits(limits);
    let oauth = OAuthCallbackRouter::with_limits(limits);
    let now = chrono::Utc::now().timestamp();

    // Owner alice fills her 2-entry quota (1s expiry so we can verify capacity release).
    for idx in 0..2 {
        let ticket = format!("alice-dt-{idx}");
        desktop
            .remember_digest(
                "comp-a",
                "alice",
                &sha256_hex(ticket.as_bytes()),
                format!("stream-{idx}"),
                now + 1,
            )
            .unwrap();
        let state = format!("alice-oa-{idx}");
        oauth
            .remember_digest("comp-a", "alice", &sha256_hex(state.as_bytes()), now + 1)
            .unwrap();
    }

    // 3rd entry for alice fails (even on a different computer).
    assert_eq!(
        desktop
            .remember_digest(
                "comp-b",
                "alice",
                &sha256_hex(b"alice-dt-overflow"),
                "stream-x",
                now + 30,
            )
            .unwrap_err()
            .error_code(),
        ErrorCode::Conflict
    );
    assert_eq!(
        oauth
            .remember_digest(
                "comp-b",
                "alice",
                &sha256_hex(b"alice-oa-overflow"),
                now + 60,
            )
            .unwrap_err()
            .error_code(),
        ErrorCode::Conflict
    );

    // Unrelated owner bob cannot use full comp-a (per-computer quota=2),
    // but retains full allocation on comp-b.
    assert_eq!(
        desktop
            .remember_digest(
                "comp-a",
                "bob",
                &sha256_hex(b"bob-comp-a"),
                "stream-b",
                now + 30,
            )
            .unwrap_err()
            .error_code(),
        ErrorCode::Conflict
    );
    for idx in 0..2 {
        desktop
            .remember_digest(
                "comp-b",
                "bob",
                &sha256_hex(format!("bob-dt-{idx}").as_bytes()),
                format!("stream-b-{idx}"),
                now + 30,
            )
            .unwrap();
        oauth
            .remember_digest(
                "comp-b",
                "bob",
                &sha256_hex(format!("bob-oa-{idx}").as_bytes()),
                now + 60,
            )
            .unwrap();
    }

    // Wait for alice's 1-second entries to expire -> expired entries release capacity automatically.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(
        desktop
            .consume(&Actor::regular("alice"), "alice-dt-0", Some("stream-0"))
            .unwrap_err()
            .error_code(),
        ErrorCode::PermissionDenied
    );
    assert_eq!(
        oauth.consume("alice-oa-0").unwrap_err().error_code(),
        ErrorCode::ResourceNotFound
    );
    // Now alice and comp-a both have capacity again.
    desktop
        .remember_digest(
            "comp-a",
            "alice",
            &sha256_hex(b"alice-dt-reclaimed"),
            "stream-new",
            chrono::Utc::now().timestamp() + 30,
        )
        .unwrap();
    oauth
        .remember_digest(
            "comp-a",
            "alice",
            &sha256_hex(b"alice-oa-reclaimed"),
            chrono::Utc::now().timestamp() + 60,
        )
        .unwrap();
}

#[tokio::test]
async fn ticket_router_atomic_single_use_concurrent_consume_wrong_owner_stream_and_replay_fail() {
    let desktop = Arc::new(DesktopTicketRouter::new());
    let oauth = Arc::new(OAuthCallbackRouter::new());
    let future = chrono::Utc::now().timestamp() + 30;

    desktop
        .remember_digest(
            "comp-1",
            "alice",
            &sha256_hex(b"concurrent-ticket"),
            "stream-expected",
            future,
        )
        .unwrap();
    oauth
        .remember_digest(
            "comp-1",
            "alice",
            &sha256_hex(b"concurrent-oauth"),
            future + 60,
        )
        .unwrap();

    // Wrong owner and wrong stream must fail without consuming.
    assert_eq!(
        desktop
            .consume(
                &Actor::regular("bob"),
                "concurrent-ticket",
                Some("stream-expected")
            )
            .unwrap_err()
            .error_code(),
        ErrorCode::PermissionDenied
    );
    assert_eq!(
        desktop
            .consume(
                &Actor::regular("alice"),
                "concurrent-ticket",
                Some("wrong-stream")
            )
            .unwrap_err()
            .error_code(),
        ErrorCode::PermissionDenied
    );

    // 16 concurrent consumers race on the desktop ticket -> exact 1 success.
    let barrier = Arc::new(tokio::sync::Barrier::new(16));
    let mut handles = Vec::with_capacity(16);
    for _ in 0..16 {
        let router = desktop.clone();
        let b = barrier.clone();
        handles.push(tokio::spawn(async move {
            b.wait().await;
            router
                .consume(
                    &Actor::regular("alice"),
                    "concurrent-ticket",
                    Some("stream-expected"),
                )
                .is_ok()
        }));
    }
    let mut successes = 0;
    for handle in handles {
        if handle.await.unwrap() {
            successes += 1;
        }
    }
    assert_eq!(successes, 1);
    // Replay fails.
    assert!(desktop
        .consume(
            &Actor::regular("alice"),
            "concurrent-ticket",
            Some("stream-expected")
        )
        .is_err());

    // 16 concurrent consumers race on the OAuth state -> exact 1 success.
    let barrier = Arc::new(tokio::sync::Barrier::new(16));
    let mut handles = Vec::with_capacity(16);
    for _ in 0..16 {
        let router = oauth.clone();
        let b = barrier.clone();
        handles.push(tokio::spawn(async move {
            b.wait().await;
            router.consume("concurrent-oauth").is_ok()
        }));
    }
    let mut oauth_successes = 0;
    for handle in handles {
        if handle.await.unwrap() {
            oauth_successes += 1;
        }
    }
    assert_eq!(oauth_successes, 1);
    assert!(oauth.consume("concurrent-oauth").is_err());
}

#[tokio::test]
async fn route_registration_failure_returns_error_before_2xx_and_restart_invalidates_routes() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("connections-restart-routes.db");
    let config = ConnectionsConfig {
        preview_base_url: None,
        callback_origin: Some("https://cloud.example.test".into()),
        cloud_auth_url: None,
        allowed_origins: vec![],
        ticket_limits: TicketRouterLimits {
            max_entries: 1,
            max_per_owner: 1,
            max_per_computer: 1,
        },
    };
    let storage = SqliteStorage::new(db_path.to_str().unwrap()).await.unwrap();
    run_migrations(storage.pool()).await.unwrap();
    let server = ConnectionsServer::new(
        ConnectionsStore::new(storage.pool().clone()),
        Arc::new(TestAuthService),
        config.clone(),
    );
    let shutdown = CancellationToken::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = server.router(shutdown.clone());
    let stop = shutdown.clone();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });

    let h = TestHarness {
        addr,
        base_url: format!("http://{addr}"),
        client: reqwest::Client::new(),
        shutdown: shutdown.clone(),
        store: server.directory().store().clone(),
    };
    let comp = h.create_computer("alice-token", "QuotaBox").await;
    let node_id = comp.node.node_id.clone();
    let lease = h
        .register_computer(&node_id, &comp.credential.token, None)
        .await;

    // Connect custom host returning distinct tickets & OAuth states per call.
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/talos/product/connect"))
            .await
            .unwrap();
    send_host_frame(
        &mut socket,
        HostToRelay::hello(
            "host-quota",
            ConnectionAuth {
                node_id: node_id.clone(),
                token: lease.lease_token.clone(),
            },
        ),
    )
    .await;
    assert!(matches!(
        next_relay_frame(&mut socket).await,
        Some(RelayToHost::Ready { .. })
    ));

    let counter = Arc::new(AtomicUsize::new(0));
    let counter_task = counter.clone();
    let host_cancel = CancellationToken::new();
    let host_stop = host_cancel.clone();
    let host_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = host_stop.cancelled() => break,
                msg = socket.next() => {
                    let Some(Ok(frame)) = msg else { break; };
                    let raw = match frame {
                        Message::Text(t) => t.as_bytes().to_vec(),
                        Message::Binary(b) => b.to_vec(),
                        Message::Ping(p) => { let _ = socket.send(Message::Pong(p)).await; continue; }
                        _ => continue,
                    };
                    if let Ok(RelayToHost::RequestHead { head }) = serde_json::from_slice::<RelayToHost>(&raw) {
                        let idx = counter_task.fetch_add(1, Ordering::SeqCst);
                        if head.path_and_query == "/v1/desktop/open" {
                            let grant = DesktopViewGrant {
                                ticket: format!("dt-quota-{idx}"),
                                stream_id: format!("ds-quota-{idx}"),
                                viewer_id: "viewer-1".into(),
                                generation: "gen-1".into(),
                                input_mode: BrowserInputMode::Control,
                                controller_id: None,
                                input_epoch: None,
                                expires_at: chrono::Utc::now().timestamp() + 30,
                            };
                            let reg = RelayRouteRegistration::from_desktop_grant(&grant).unwrap();
                            send_host_frame(&mut socket, HostToRelay::ResponseHead {
                                head: RelayResponseHead {
                                    stream_id: head.stream_id,
                                    status: 200,
                                    headers: vec![RelayHeader { name: "content-type".into(), value: "application/json".into() }],
                                    route_registration: Some(reg),
                                },
                            }).await;
                            send_host_frame(&mut socket, HostToRelay::Data {
                                stream_id: head.stream_id,
                                sequence: 1,
                                data: serde_json::to_vec(&ApiResponse::success(grant)).unwrap(),
                            }).await;
                            send_host_frame(&mut socket, HostToRelay::End { stream_id: head.stream_id }).await;
                        } else if head.path_and_query == "/v1/mcp/servers/auth/start" {
                            let started = McpAuthenticationStartResponse {
                                server: McpDefinitionRef::Plugin { install_id: PluginInstallId("p".into()) },
                                attempt_id: format!("attempt-{idx}"),
                                authorization_url: format!("https://idp.test/auth?state=oa-quota-{idx}"),
                                expires_at: chrono::Utc::now().timestamp() + 300,
                            };
                            let reg = RelayRouteRegistration::from_mcp_oauth(&started).unwrap();
                            send_host_frame(&mut socket, HostToRelay::ResponseHead {
                                head: RelayResponseHead {
                                    stream_id: head.stream_id,
                                    status: 200,
                                    headers: vec![RelayHeader { name: "content-type".into(), value: "application/json".into() }],
                                    route_registration: Some(reg),
                                },
                            }).await;
                            send_host_frame(&mut socket, HostToRelay::Data {
                                stream_id: head.stream_id,
                                sequence: 1,
                                data: serde_json::to_vec(&ApiResponse::success(started)).unwrap(),
                            }).await;
                            send_host_frame(&mut socket, HostToRelay::End { stream_id: head.stream_id }).await;
                        }
                    }
                }
            }
        }
    });

    // 1st desktop open succeeds and emits zero internal headers.
    let resp1 = h
        .client
        .post(format!("{}/v1/desktop/open", h.base_url))
        .bearer_auth("alice-token")
        .header("x-talos-computer", &node_id)
        .json(&DesktopOpenRequest {
            node_id: node_id.clone(),
            target_id: "managed".into(),
            viewer_id: "viewer-1".into(),
            generation: "gen-1".into(),
            input_mode: BrowserInputMode::Control,
            controller_id: None,
            input_epoch: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    for (name, _) in resp1.headers() {
        assert!(!name.as_str().contains("product-operation"));
        assert!(!name.as_str().contains("route-registration"));
    }

    // 2nd desktop open fails with 409 Conflict BEFORE any 2xx response is visible!
    let resp2 = h
        .client
        .post(format!("{}/v1/desktop/open", h.base_url))
        .bearer_auth("alice-token")
        .header("x-talos-computer", &node_id)
        .json(&DesktopOpenRequest {
            node_id: node_id.clone(),
            target_id: "managed".into(),
            viewer_id: "viewer-1".into(),
            generation: "gen-1".into(),
            input_mode: BrowserInputMode::Control,
            controller_id: None,
            input_epoch: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::CONFLICT);

    // 1st OAuth start succeeds; 2nd fails with 409 Conflict BEFORE 2xx!
    let mcp_req = McpAuthenticationStartRequest {
        node_id: None,
        server: McpDefinitionRef::Plugin {
            install_id: PluginInstallId("p".into()),
        },
        config: McpOAuthConfig {
            scopes: vec!["read".into()],
            ..Default::default()
        },
        client_secret: None,
    };
    let (oa1, _) = h
        .call(
            Method::POST,
            "/v1/mcp/servers/auth/start",
            Some("alice-token"),
            Some(&node_id),
            Some(&mcp_req),
        )
        .await;
    assert_eq!(oa1, StatusCode::OK);
    let (oa2, _) = h
        .call(
            Method::POST,
            "/v1/mcp/servers/auth/start",
            Some("alice-token"),
            Some(&node_id),
            Some(&mcp_req),
        )
        .await;
    assert_eq!(oa2, StatusCode::CONFLICT);

    // Simulate server restart on the same SQLite DB -> outstanding tickets & OAuth states are gone,
    // and SQLite still contains zero ticket/OAuth/business tables.
    host_cancel.cancel();
    let _ = host_task.await;
    shutdown.cancel();
    let _ = server_task.await;
    storage.pool().close().await;

    let reopened = SqliteStorage::new(db_path.to_str().unwrap()).await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name <> '_sqlx_migrations' ORDER BY name",
    )
    .fetch_all(reopened.pool())
    .await
    .unwrap();
    assert_eq!(tables, vec!["agent_nodes"]);
    let restarted = ConnectionsServer::new(
        ConnectionsStore::new(reopened.pool().clone()),
        Arc::new(TestAuthService),
        config,
    );
    assert!(restarted
        .desktop_tickets()
        .consume(&Actor::regular("alice"), "dt-quota-0", Some("ds-quota-0"))
        .is_err());
    assert!(restarted.oauth_callbacks().consume("oa-quota-1").is_err());
    reopened.pool().close().await;
}

#[tokio::test]
async fn relay_streams_product_body_untouched_before_completion_with_backpressure_and_cancellation()
{
    let h = TestHarness::start(ConnectionsConfig::default()).await;
    let comp = h.create_computer("alice-token", "StreamBox").await;
    let node_id = comp.node.node_id.clone();
    let lease = h
        .register_computer(&node_id, &comp.credential.token, None)
        .await;

    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{}/talos/product/connect", h.addr))
            .await
            .unwrap();
    send_host_frame(
        &mut socket,
        HostToRelay::hello(
            "host-stream",
            ConnectionAuth {
                node_id: node_id.clone(),
                token: lease.lease_token,
            },
        ),
    )
    .await;
    assert!(matches!(
        next_relay_frame(&mut socket).await,
        Some(RelayToHost::Ready { .. })
    ));

    // 1. Streaming before completion + byte-for-byte delivery > 64KB + bounded backpressure.
    let client_task = tokio::spawn({
        let client = h.client.clone();
        let url = format!("{}/v1/files/big-stream/content", h.base_url);
        let node_id = node_id.clone();
        async move {
            client
                .get(url)
                .bearer_auth("alice-token")
                .header("x-talos-computer", &node_id)
                .send()
                .await
                .unwrap()
        }
    });

    let stream_id = loop {
        if let Some(RelayToHost::RequestHead { head }) = next_relay_frame(&mut socket).await {
            break head.stream_id;
        }
    };
    send_host_frame(
        &mut socket,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id,
                status: 200,
                headers: vec![RelayHeader {
                    name: "content-type".into(),
                    value: "application/octet-stream".into(),
                }],
                route_registration: None,
            },
        },
    )
    .await;
    let first_chunk = vec![0xAA; RELAY_CHUNK_BYTES];
    send_host_frame(
        &mut socket,
        HostToRelay::Data {
            stream_id,
            sequence: 1,
            data: first_chunk.clone(),
        },
    )
    .await;

    // Client receives 200 + first chunk BEFORE Host sends remaining chunks or End!
    let mut resp = tokio::time::timeout(Duration::from_secs(3), client_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut received = Vec::new();
    let chunk1 = tokio::time::timeout(Duration::from_secs(3), resp.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    received.extend_from_slice(&chunk1);
    assert!(!received.is_empty());

    // Host sends more than RELAY_WINDOW_FRAMES chunks and completes byte-for-byte.
    let total_chunks = (RELAY_WINDOW_FRAMES + 3) as usize;
    let mut expected = first_chunk;
    for seq in 2..=total_chunks {
        let data = vec![seq as u8; RELAY_CHUNK_BYTES];
        expected.extend_from_slice(&data);
        send_host_frame(
            &mut socket,
            HostToRelay::Data {
                stream_id,
                sequence: seq as u64,
                data,
            },
        )
        .await;
    }
    send_host_frame(&mut socket, HostToRelay::End { stream_id }).await;

    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(5), resp.chunk())
        .await
        .unwrap()
        .unwrap()
    {
        received.extend_from_slice(&chunk);
    }
    assert_eq!(received.len(), expected.len());
    assert_eq!(received, expected);

    // 2. Cancellation: dropping client mid-stream triggers RelayToHost::Cancel on Host.
    let cancel_client = tokio::spawn({
        let client = h.client.clone();
        let url = format!("{}/v1/files/cancel-stream/content", h.base_url);
        let node_id = node_id.clone();
        async move {
            client
                .get(url)
                .bearer_auth("alice-token")
                .header("x-talos-computer", &node_id)
                .send()
                .await
                .unwrap()
        }
    });
    let cancel_id = loop {
        if let Some(RelayToHost::RequestHead { head }) = next_relay_frame(&mut socket).await {
            break head.stream_id;
        }
    };
    send_host_frame(
        &mut socket,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id: cancel_id,
                status: 200,
                headers: vec![],
                route_registration: None,
            },
        },
    )
    .await;
    let cancel_resp = cancel_client.await.unwrap();
    drop(cancel_resp);
    let saw_cancel = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(RelayToHost::Cancel { stream_id }) = next_relay_frame(&mut socket).await {
                if stream_id == cancel_id {
                    break true;
                }
            }
        }
    })
    .await
    .unwrap();
    assert!(saw_cancel);
}
