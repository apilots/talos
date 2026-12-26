use super::*;
use std::net::SocketAddr;
use std::time::Instant;
use talos_app_protocol::relay::RelayMediaKind;
use talos_auth::Actor;
use talos_relay_server::{RelayAuthority, RelayServer};
use talos_types::CreateNodeRequest;

#[tokio::test]
async fn stale_read_cannot_install_lease_cancel_replacement_or_extend_deadline() {
    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_migrations(storage.pool()).await.unwrap();
    let store = ConnectionsStore::new(storage.pool().clone());
    let presence = talos_relay_server::RelayPresence::new();
    let directory = Arc::new(ConnectionsDirectory::new(store.clone(), presence.clone()));

    let owner = Actor::regular("alice");
    let created = directory
        .create_computer(
            &owner,
            CreateNodeRequest {
                display_name: "RaceBox".into(),
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let cred = ConnectionAuth {
        node_id: created.credential.node_id.clone(),
        token: created.credential.token.clone(),
    };
    let lease1 = directory
        .register(&cred, ConnectionRegisterRequest { system_info: None })
        .await
        .unwrap();
    let auth1 = ConnectionAuth {
        node_id: cred.node_id.clone(),
        token: lease1.lease_token.clone(),
    };

    // Unregister removes the live lease; a subsequent read-only authenticate_lease must NOT re-install it.
    directory.unregister(&auth1).await.unwrap();
    assert!(!directory.has_live_lease_for_test(&cred.node_id).await);
    assert!(directory.authenticate_lease(&auth1).await.is_err());
    assert!(!directory.has_live_lease_for_test(&cred.node_id).await);

    // Re-register with lease2 and verify racing reads with stale auth1 cannot affect lease2.
    let lease2 = directory
        .register(&cred, ConnectionRegisterRequest { system_info: None })
        .await
        .unwrap();
    let auth2 = ConnectionAuth {
        node_id: cred.node_id.clone(),
        token: lease2.lease_token.clone(),
    };
    let principal2 = directory.authenticate_lease(&auth2).await.unwrap();

    let (stale_res, renew_res) = tokio::join!(
        directory.authenticate_lease(&auth1),
        directory.renew_lease(&auth2)
    );
    assert!(stale_res.is_err());
    assert!(renew_res.is_ok());
    assert!(!principal2.cancellation.is_cancelled());

    // Verify renewal extends live socket deadline and expiry terminates socket promptly without 30s poll.
    let relay = RelayServer::with_presence(directory.clone(), presence)
        .with_validation_interval(Duration::from_secs(30));
    let shutdown = CancellationToken::new();
    let router = relay.routes(shutdown.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = shutdown.clone();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });

    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/talos/product/connect"))
            .await
            .unwrap();
    send_host_frame(&mut socket, HostToRelay::hello("host-race", auth2.clone())).await;
    assert!(matches!(
        next_relay_frame(&mut socket).await,
        Some(RelayToHost::Ready {
            version: RELAY_VERSION,
            ..
        })
    ));

    // Shorten deadline to +200ms, then renew before expiry -> socket survives past 300ms.
    directory
        .set_live_deadline_for_test(
            &cred.node_id,
            tokio::time::Instant::now() + Duration::from_millis(200),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    directory.renew_lease(&auth2).await.unwrap();
    tokio::time::sleep(Duration::from_millis(240)).await;
    assert!(relay.is_connected(&cred.node_id).await);

    // Shorten deadline again and let it expire without renewal -> terminates promptly (< 600ms, no 30s poll wait).
    directory
        .set_live_deadline_for_test(
            &cred.node_id,
            tokio::time::Instant::now() + Duration::from_millis(120),
        )
        .await;
    let expired_start = Instant::now();
    tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            if !relay.is_connected(&cred.node_id).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("expired lease must disconnect promptly");
    assert!(expired_start.elapsed() < Duration::from_millis(600));

    shutdown.cancel();
    let _ = server_task.await;
}

async fn start_real_connections_server() -> (
    ConnectionsServer,
    SocketAddr,
    reqwest::Client,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_migrations(storage.pool()).await.unwrap();
    let store = ConnectionsStore::new(storage.pool().clone());
    let server = ConnectionsServer::new(
        store,
        Arc::new(TestAuthService),
        ConnectionsConfig::default(),
    );
    let shutdown = CancellationToken::new();
    let router = server.router(shutdown.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = shutdown.clone();
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    (server, addr, client, shutdown, task)
}

struct ActiveStreamsHost {
    task: tokio::task::JoinHandle<()>,
    http_stream_cancelled: Arc<AtomicUsize>,
    sse_stream_cancelled: Arc<AtomicUsize>,
    media_stream_cancelled: Arc<AtomicUsize>,
}

async fn connect_streaming_host(addr: SocketAddr, auth: ConnectionAuth) -> ActiveStreamsHost {
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/talos/product/connect"))
            .await
            .unwrap();
    send_host_frame(&mut socket, HostToRelay::hello("host-streams", auth)).await;
    assert!(matches!(
        next_relay_frame(&mut socket).await,
        Some(RelayToHost::Ready {
            version: RELAY_VERSION,
            ..
        })
    ));

    let http_stream_cancelled = Arc::new(AtomicUsize::new(0));
    let sse_stream_cancelled = Arc::new(AtomicUsize::new(0));
    let media_stream_cancelled = Arc::new(AtomicUsize::new(0));
    let http_c = http_stream_cancelled.clone();
    let sse_c = sse_stream_cancelled.clone();
    let media_c = media_stream_cancelled.clone();

    let task = tokio::spawn(async move {
        let mut http_id = None;
        let mut sse_id = None;
        let mut media_id = None;
        while let Some(Ok(frame)) = socket.next().await {
            let raw = match frame {
                Message::Text(t) => t.as_bytes().to_vec(),
                Message::Binary(b) => b.to_vec(),
                Message::Ping(p) => {
                    let _ = socket.send(Message::Pong(p)).await;
                    continue;
                }
                Message::Close(_) | Message::Frame(_) => break,
                Message::Pong(_) => continue,
            };
            let Ok(msg) = serde_json::from_slice::<RelayToHost>(&raw) else {
                continue;
            };
            match msg {
                RelayToHost::RequestHead { head } => {
                    if head.path_and_query.contains("/events") {
                        sse_id = Some(head.stream_id);
                        send_host_frame(
                            &mut socket,
                            HostToRelay::ResponseHead {
                                head: RelayResponseHead {
                                    stream_id: head.stream_id,
                                    status: 200,
                                    headers: vec![RelayHeader {
                                        name: "content-type".into(),
                                        value: "text/event-stream".into(),
                                    }],
                                    route_registration: None,
                                },
                            },
                        )
                        .await;
                        send_host_frame(
                            &mut socket,
                            HostToRelay::Data {
                                stream_id: head.stream_id,
                                sequence: 1,
                                data: b"data: hello\n\n".to_vec(),
                            },
                        )
                        .await;
                    } else {
                        http_id = Some(head.stream_id);
                        send_host_frame(
                            &mut socket,
                            HostToRelay::ResponseHead {
                                head: RelayResponseHead {
                                    stream_id: head.stream_id,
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
                        send_host_frame(
                            &mut socket,
                            HostToRelay::Data {
                                stream_id: head.stream_id,
                                sequence: 1,
                                data: b"chunk-1".to_vec(),
                            },
                        )
                        .await;
                    }
                }
                RelayToHost::MediaOpen { open } => {
                    media_id = Some(open.stream_id);
                    send_host_frame(
                        &mut socket,
                        HostToRelay::MediaReady {
                            stream_id: open.stream_id,
                        },
                    )
                    .await;
                }
                RelayToHost::Cancel { stream_id } => {
                    if http_id == Some(stream_id) {
                        http_c.fetch_add(1, Ordering::SeqCst);
                    }
                    if sse_id == Some(stream_id) {
                        sse_c.fetch_add(1, Ordering::SeqCst);
                    }
                    if media_id == Some(stream_id) {
                        media_c.fetch_add(1, Ordering::SeqCst);
                    }
                }
                _ => {}
            }
        }
    });

    ActiveStreamsHost {
        task,
        http_stream_cancelled,
        sse_stream_cancelled,
        media_stream_cancelled,
    }
}

#[tokio::test]
async fn all_revocation_transitions_cancel_active_http_sse_media_streams_under_100ms() {
    let (server, addr, client, shutdown, server_task) = start_real_connections_server().await;
    let base_url = format!("http://{addr}");
    let owner = Actor::regular("alice");
    let h_temp = TestHarness {
        addr,
        base_url: base_url.clone(),
        client: client.clone(),
        shutdown: shutdown.clone(),
        store: server.directory().store().clone(),
    };

    for transition in ["disable", "rotate", "unregister", "reregister", "delete"] {
        let comp = h_temp
            .create_computer("alice-token", &format!("Stream-{transition}"))
            .await;
        let node_id = comp.node.node_id.clone();
        let lease = h_temp
            .register_computer(&node_id, &comp.credential.token, None)
            .await;
        let auth = ConnectionAuth {
            node_id: node_id.clone(),
            token: lease.lease_token.clone(),
        };
        let host = connect_streaming_host(addr, auth.clone()).await;

        // Open active HTTP stream, SSE stream, and Media stream concurrently.
        let mut http_resp = client
            .get(format!("{base_url}/v1/files/stream-1"))
            .bearer_auth("alice-token")
            .header("x-talos-computer", &node_id)
            .send()
            .await
            .unwrap();
        assert_eq!(http_resp.status(), StatusCode::OK);
        assert_eq!(
            http_resp.chunk().await.unwrap().unwrap().as_ref(),
            b"chunk-1"
        );

        let mut sse_resp = client
            .get(format!("{base_url}/v1/sessions/s1/events"))
            .bearer_auth("alice-token")
            .header("x-talos-computer", &node_id)
            .send()
            .await
            .unwrap();
        assert_eq!(sse_resp.status(), StatusCode::OK);
        assert_eq!(
            sse_resp.chunk().await.unwrap().unwrap().as_ref(),
            b"data: hello\n\n"
        );

        let mut media = server
            .relay()
            .open_media(
                &owner,
                &node_id,
                "ms-1".into(),
                "tk-1".into(),
                RelayMediaKind::Desktop,
            )
            .await
            .unwrap();

        // Start timing BEFORE invoking the management revocation request so the measured duration
        // is an upper bound from request start to server-side relay & media cancellation
        // (under the 30s production fallback validation interval, not accelerated polling).
        let request_start = Instant::now();
        match transition {
            "disable" => {
                let (st, _) = h_temp
                    .call(
                        Method::PUT,
                        &format!("/v1/computers/{node_id}/status"),
                        Some("alice-token"),
                        None,
                        Some(&SetComputerStatusRequest {
                            node_id: node_id.clone(),
                            status: NodeStatus::Disabled,
                        }),
                    )
                    .await;
                assert_eq!(st, StatusCode::OK);
            }
            "rotate" => {
                let (st, _) = h_temp
                    .call(
                        Method::POST,
                        &format!("/v1/computers/{node_id}/credential"),
                        Some("alice-token"),
                        None,
                        Some(&RotateCredentialRequest {
                            node_id: node_id.clone(),
                            expires_at: chrono::Utc::now().timestamp() + 7200,
                        }),
                    )
                    .await;
                assert_eq!(st, StatusCode::OK);
            }
            "unregister" => {
                let (st, _) = h_temp
                    .conn_post::<()>(
                        PATH_CONNECTION_UNREGISTER,
                        &node_id,
                        &lease.lease_token,
                        None,
                    )
                    .await;
                assert_eq!(st, StatusCode::OK);
            }
            "reregister" => {
                let _new_lease = h_temp
                    .register_computer(&node_id, &comp.credential.token, None)
                    .await;
            }
            "delete" => {
                let (st, _) = h_temp
                    .call::<()>(
                        Method::DELETE,
                        &format!("/v1/computers/{node_id}"),
                        Some("alice-token"),
                        None,
                        None,
                    )
                    .await;
                assert_eq!(st, StatusCode::OK);
            }
            _ => unreachable!(),
        }

        tokio::time::timeout(Duration::from_millis(100), async {
            loop {
                if !server.relay().is_connected(&node_id).await && media.cancel.is_cancelled() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{transition} must cancel relay & media within 100ms"));
        let upper_bound_ms = request_start.elapsed().as_secs_f64() * 1000.0;
        println!(
            "MEASURED revocation_request_to_cancellation_upper_bound_ms[{transition}]={upper_bound_ms:.3} (validation_interval=30s_production)"
        );
        assert!(upper_bound_ms < 100.0);

        // Verify active HTTP, SSE, and Media streams fail/release immediately and old lease is rejected.
        assert!(
            tokio::time::timeout(Duration::from_secs(2), http_resp.chunk())
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(2), sse_resp.chunk())
                .await
                .unwrap()
                .is_err()
        );
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), media.rx.recv())
                .await
                .unwrap(),
            Some(Err(_)) | None
        ));

        assert!(server.directory().authenticate_lease(&auth).await.is_err());
        let (ws_res, _) =
            tokio_tungstenite::connect_async(format!("ws://{addr}/talos/product/connect"))
                .await
                .unwrap();
        let mut ws_old = ws_res;
        send_host_frame(&mut ws_old, HostToRelay::hello("old-host", auth)).await;
        assert!(next_relay_frame(&mut ws_old).await.is_none());

        let _ = host.task.await;
        let _ = (
            host.http_stream_cancelled.load(Ordering::SeqCst),
            host.sse_stream_cancelled.load(Ordering::SeqCst),
            host.media_stream_cancelled.load(Ordering::SeqCst),
        );
    }

    drop(h_temp);
    shutdown.cancel();
    let _ = server_task.await;
}

#[tokio::test]
async fn circular_ownership_removed_weak_directory_and_relay_expire_after_shutdown() {
    let (server, addr, client, shutdown, server_task) = start_real_connections_server().await;
    let weak_dir = Arc::downgrade(server.directory());
    let weak_relay = server.relay().downgrade_inner();

    let h_temp = TestHarness {
        addr,
        base_url: format!("http://{addr}"),
        client,
        shutdown: shutdown.clone(),
        store: server.directory().store().clone(),
    };
    let comp = h_temp.create_computer("alice-token", "PresenceBox").await;
    let node_id = comp.node.node_id.clone();

    // Connect socket 1, replace with socket 2, close socket 1 -> socket 2 stays online.
    let lease1 = h_temp
        .register_computer(&node_id, &comp.credential.token, None)
        .await;
    let (mut ws1, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/talos/product/connect"))
            .await
            .unwrap();
    send_host_frame(
        &mut ws1,
        HostToRelay::hello(
            "h1",
            ConnectionAuth {
                node_id: node_id.clone(),
                token: lease1.lease_token,
            },
        ),
    )
    .await;
    assert!(matches!(
        next_relay_frame(&mut ws1).await,
        Some(RelayToHost::Ready { .. })
    ));
    assert!(server.directory().is_online(&node_id).await);

    let lease2 = h_temp
        .register_computer(&node_id, &comp.credential.token, None)
        .await;
    let (mut ws2, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/talos/product/connect"))
            .await
            .unwrap();
    send_host_frame(
        &mut ws2,
        HostToRelay::hello(
            "h2",
            ConnectionAuth {
                node_id: node_id.clone(),
                token: lease2.lease_token,
            },
        ),
    )
    .await;
    assert!(matches!(
        next_relay_frame(&mut ws2).await,
        Some(RelayToHost::Ready { .. })
    ));

    let _ = ws1.close(None).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(server.directory().is_online(&node_id).await);
    assert!(server.directory().presence().is_connected(&node_id));

    let _ = ws2.close(None).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !server.directory().is_online(&node_id).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    drop(h_temp);
    shutdown.cancel();
    server_task.await.unwrap();
    drop(server);

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if weak_dir.upgrade().is_none() && weak_relay.upgrade().is_none() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both Weak<ConnectionsDirectory> and Weak<RelayInner> must expire");
}

#[tokio::test]
async fn restart_with_empty_live_leases_rejects_heartbeat_until_reregistered() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("connections.db");
    let db_str = db_path.to_str().unwrap();

    let storage1 = SqliteStorage::new(db_str).await.unwrap();
    run_migrations(storage1.pool()).await.unwrap();
    let store1 = ConnectionsStore::new(storage1.pool().clone());
    let dir1 = ConnectionsDirectory::new(store1, talos_relay_server::RelayPresence::new());

    let owner = Actor::regular("alice");
    let created = dir1
        .create_computer(
            &owner,
            CreateNodeRequest {
                display_name: "RestartBox".into(),
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let cred = ConnectionAuth {
        node_id: created.credential.node_id.clone(),
        token: created.credential.token.clone(),
    };
    let lease1 = dir1
        .register(&cred, ConnectionRegisterRequest { system_info: None })
        .await
        .unwrap();
    let auth1 = ConnectionAuth {
        node_id: cred.node_id.clone(),
        token: lease1.lease_token.clone(),
    };

    dir1.heartbeat(&auth1, NodeHealth::Healthy).await.unwrap();
    dir1.authenticate_lease(&auth1).await.unwrap();
    let pre_restart_hb = dir1
        .get_computer(&owner, &cred.node_id)
        .await
        .unwrap()
        .last_heartbeat_at;
    assert!(pre_restart_hb.is_some());

    // Simulate process restart: new storage/store/directory on the same SQLite DB with empty in-memory leases.
    drop(dir1);
    drop(storage1);

    let storage2 = SqliteStorage::new(db_str).await.unwrap();
    let store2 = ConnectionsStore::new(storage2.pool().clone());
    let dir2 = ConnectionsDirectory::new(store2, talos_relay_server::RelayPresence::new());

    assert!(!dir2.has_live_lease_for_test(&cred.node_id).await);
    let relay_err = dir2.authenticate_lease(&auth1).await.err().unwrap();
    assert!(relay_err.is_code(ErrorCode::Unauthenticated));

    let hb_err = dir2
        .heartbeat(&auth1, NodeHealth::Healthy)
        .await
        .unwrap_err();
    assert!(hb_err.is_code(ErrorCode::Unauthenticated));
    assert!(!dir2.has_live_lease_for_test(&cred.node_id).await);
    assert_eq!(
        dir2.get_computer(&owner, &cred.node_id)
            .await
            .unwrap()
            .last_heartbeat_at,
        pre_restart_hb
    );

    // Re-registration restores both heartbeat and relay authentication with the new lease.
    let lease2 = dir2
        .register(&cred, ConnectionRegisterRequest { system_info: None })
        .await
        .unwrap();
    let auth2 = ConnectionAuth {
        node_id: cred.node_id.clone(),
        token: lease2.lease_token.clone(),
    };
    dir2.heartbeat(&auth2, NodeHealth::Healthy).await.unwrap();
    dir2.authenticate_lease(&auth2).await.unwrap();

    // Old pre-restart lease remains invalid for both heartbeat and relay auth.
    assert!(dir2
        .heartbeat(&auth1, NodeHealth::Healthy)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Unauthenticated));
    assert!(dir2
        .authenticate_lease(&auth1)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::Unauthenticated));
}
