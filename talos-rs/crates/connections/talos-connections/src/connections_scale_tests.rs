use super::*;

#[tokio::test]
async fn idle_100_wss_connections_periodic_sqlite_reads_stay_within_budget() {
    // 1) Verify production default is 30s and produces 0 periodic reads during a 1.5s idle window.
    let default_storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_device_migrations(default_storage.pool()).await.unwrap();
    let default_store = ConnectionsStore::new(default_storage.pool().clone());
    let default_cloud = TestCloudAuth::start().await;
    let default_server = ConnectionsServer::new(
        default_store.clone(),
        default_cloud.service(),
        ConnectionsConfig::default(),
    );
    assert_eq!(
        default_server.relay().validation_interval(),
        Duration::from_secs(30)
    );
    let default_shutdown = CancellationToken::new();
    let default_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let default_addr = default_listener.local_addr().unwrap();
    let default_router = default_server.router(default_shutdown.clone());
    let default_stop = default_shutdown.clone();
    let default_task = tokio::spawn(async move {
        axum::serve(default_listener, default_router)
            .with_graceful_shutdown(default_stop.cancelled_owned())
            .await
            .unwrap();
    });
    let default_h = TestHarness::attach_server(
        default_addr,
        reqwest::Client::new(),
        default_shutdown.clone(),
        default_store.clone(),
        Some(default_cloud),
    );
    let c0 = default_h.create_computer("alice-token", "Default30s").await;
    let l0 = default_h
        .register_computer(&c0.node.node_id, &c0.credential.token, None)
        .await;
    let auth0 = ConnectionAuth {
        node_id: c0.node.node_id,
        token: l0.lease_token,
    };
    let h0 = default_h.connect_host("default", auth0.clone()).await;
    default_store.reset_read_count();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        default_store.read_count(),
        0,
        "default 30s fallback must do 0 periodic reads in 1.5s"
    );

    // Measure heartbeat, renewal, and forwarded HTTP request SQLite read traffic on the
    // 30s default host so the 100-connection 800ms validation loop cannot add background reads
    // to the shared counter while these per-action requests are in flight.
    default_store.reset_read_count();
    let (hb_status, _) = default_h
        .conn_post(
            PATH_CONNECTION_HEARTBEAT,
            &auth0.node_id,
            &auth0.token,
            Some(&ConnectionHeartbeatRequest {
                health: NodeHealth::Healthy,
            }),
        )
        .await;
    assert_eq!(hb_status, StatusCode::OK);
    let heartbeat_reads = default_store.read_count();
    assert_eq!(heartbeat_reads, 0, "heartbeat must validate in the update");

    default_store.reset_read_count();
    let (rn_status, _) = default_h
        .conn_post::<()>(
            PATH_CONNECTION_RENEW_LEASE,
            &auth0.node_id,
            &auth0.token,
            None,
        )
        .await;
    assert_eq!(rn_status, StatusCode::OK);
    let renewal_reads = default_store.read_count();
    assert_eq!(renewal_reads, 1);

    default_store.reset_read_count();
    let (req_status, _) = default_h
        .call::<()>(
            Method::GET,
            "/v1/workspace/info",
            Some("alice-token"),
            Some(&auth0.node_id),
            None,
        )
        .await;
    assert_eq!(req_status, StatusCode::OK);
    let request_reads = default_store.read_count();
    assert_eq!(
        request_reads, 0,
        "warm HTTP admission must use the live lease"
    );

    h0.disconnect.cancel();
    let _ = h0.task.await;
    default_shutdown.cancel();
    let _ = default_task.await;

    // 2) Measure 100 real idle WSS connections across 2 fallback validation intervals (800ms each).
    let storage = SqliteStorage::new_with_max_connections(":memory:", 4)
        .await
        .unwrap();
    run_device_migrations(storage.pool()).await.unwrap();
    let store = ConnectionsStore::new(storage.pool().clone());
    let interval = Duration::from_millis(800);
    let cloud = TestCloudAuth::start().await;
    let server =
        ConnectionsServer::new(store.clone(), cloud.service(), ConnectionsConfig::default())
            .with_relay_validation_interval(interval);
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
    let h = TestHarness::attach_server(
        addr,
        reqwest::Client::new(),
        shutdown.clone(),
        store.clone(),
        Some(cloud),
    );

    const CONN_COUNT: usize = 100;
    let mut hosts = Vec::with_capacity(CONN_COUNT);
    for idx in 0..CONN_COUNT {
        let comp = h
            .create_computer("alice-token", &format!("IdleBox-{idx:03}"))
            .await;
        let lease = h
            .register_computer(&comp.node.node_id, &comp.credential.token, None)
            .await;
        let host = h
            .connect_host(
                "idle",
                ConnectionAuth {
                    node_id: comp.node.node_id,
                    token: lease.lease_token,
                },
            )
            .await;
        hosts.push(host);
    }

    // Reset counter right after all 100 sockets are established, then wait across 2 intervals (1.8s).
    store.reset_read_count();
    let measure_start = std::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(1800)).await;
    let measure_elapsed = measure_start.elapsed();
    let periodic_reads = store.read_count();
    let actual_reads_per_sec = periodic_reads as f64 / measure_elapsed.as_secs_f64();
    let prod_reads_per_sec = actual_reads_per_sec * (0.8 / 30.0);

    println!(
        "MEASURED 100_idle_wss elapsed_ms={} periodic_reads_2_ticks={periodic_reads} \
         actual_reads_per_sec={actual_reads_per_sec:.2} prod_30s_reads_per_sec={prod_reads_per_sec:.2} \
         heartbeat_reads={heartbeat_reads} renewal_reads={renewal_reads} request_reads={request_reads}",
        measure_elapsed.as_millis()
    );

    assert!(
        (100..=300).contains(&periodic_reads),
        "unexpected periodic_reads={periodic_reads}"
    );
    assert!(
        prod_reads_per_sec <= 6.0,
        "prod_reads_per_sec={prod_reads_per_sec:.2} exceeded 6.0"
    );

    for host in hosts {
        host.disconnect.cancel();
        let _ = host.task.await;
    }
    shutdown.cancel();
    let _ = server_task.await;
}
