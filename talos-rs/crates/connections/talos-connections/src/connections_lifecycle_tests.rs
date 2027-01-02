use super::*;
use talos_types::{ConnectionVerifyResponse, CreateNodeRequest, PATH_CONNECTION_VERIFY};

#[tokio::test]
async fn computer_directory_lifecycle_unique_names_and_strict_owner_isolation() {
    let h = TestHarness::start(ConnectionsConfig::default()).await;
    let alice_comp = h.create_computer("alice-token", "MacBook").await;
    let node_id = alice_comp.node.node_id.clone();

    let dup_body = json!({ "displayName": "  macbook  ", "credentialExpiresAt": chrono::Utc::now().timestamp() + 3600 });
    let (dup_status, dup_bytes) = h
        .call(
            Method::POST,
            "/v1/computers",
            Some("alice-token"),
            None,
            Some(&dup_body),
        )
        .await;
    assert_eq!(dup_status, StatusCode::CONFLICT);
    assert!(
        matches!(serde_json::from_slice::<ApiResponse<CreatedNode>>(&dup_bytes).unwrap(), ApiResponse::Error { error } if error.code == ErrorCode::AlreadyExists)
    );
    assert_ne!(
        h.create_computer("bob-token", "MacBook").await.node.node_id,
        node_id
    );

    let sys_info = sample_system_info();
    let lease = h
        .register_computer(
            &node_id,
            &alice_comp.credential.token,
            Some(sys_info.clone()),
        )
        .await;
    assert_eq!(lease.owner_user_id, "alice");

    let (rs, rb) = h
        .conn_post::<()>(
            PATH_CONNECTION_RENEW_LEASE,
            &node_id,
            &lease.lease_token,
            None,
        )
        .await;
    assert_eq!(rs, StatusCode::OK);
    let renewed: ConnectionLeaseResponse = decode_success(&rb);
    assert!(renewed.lease_expires_at >= lease.lease_expires_at);

    let (hs, hb_bytes) = h
        .conn_post(
            PATH_CONNECTION_HEARTBEAT,
            &node_id,
            &renewed.lease_token,
            Some(&ConnectionHeartbeatRequest {
                health: NodeHealth::Healthy,
            }),
        )
        .await;
    assert_eq!(hs, StatusCode::OK);
    assert!(
        decode_success::<ConnectionHeartbeatResponse>(&hb_bytes).lease_expires_at
            >= lease.lease_expires_at
    );

    let (gs, gb) = h
        .call::<()>(
            Method::GET,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert_eq!(gs, StatusCode::OK);
    let info: NodeInfo = decode_success(&gb);
    assert_eq!(info.health, NodeHealth::Healthy);
    assert!(info.last_heartbeat_at.is_some() && info.system_info == Some(sys_info.clone()));

    for foreign in ["admin-token", "bob-token"] {
        let (s, _) = h
            .call::<()>(
                Method::GET,
                &format!("/v1/computers/{node_id}"),
                Some(foreign),
                None,
                None,
            )
            .await;
        assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN));

        let rename = RenameComputerRequest {
            node_id: node_id.clone(),
            display_name: "Stolen".into(),
        };
        let (s, _) = h
            .call(
                Method::PATCH,
                &format!("/v1/computers/{node_id}/name"),
                Some(foreign),
                None,
                Some(&rename),
            )
            .await;
        assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN));

        let st = SetComputerStatusRequest {
            node_id: node_id.clone(),
            status: NodeStatus::Disabled,
        };
        let (mut s, _) = h
            .call(
                Method::PUT,
                &format!("/v1/computers/{node_id}/status"),
                Some(foreign),
                None,
                Some(&st),
            )
            .await;
        if s == StatusCode::METHOD_NOT_ALLOWED {
            (s, _) = h
                .call(
                    Method::PATCH,
                    &format!("/v1/computers/{node_id}/status"),
                    Some(foreign),
                    None,
                    Some(&st),
                )
                .await;
        }
        assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN));

        let rot = RotateCredentialRequest {
            node_id: node_id.clone(),
            expires_at: chrono::Utc::now().timestamp() + 7200,
        };
        let (s, _) = h
            .call(
                Method::POST,
                &format!("/v1/computers/{node_id}/credential"),
                Some(foreign),
                None,
                Some(&rot),
            )
            .await;
        assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN));

        let (s, _) = h
            .call::<()>(
                Method::DELETE,
                &format!("/v1/computers/{node_id}"),
                Some(foreign),
                None,
                None,
            )
            .await;
        assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN));
    }

    let (us, ub) = h
        .conn_post::<()>(
            PATH_CONNECTION_UNREGISTER,
            &node_id,
            &renewed.lease_token,
            None,
        )
        .await;
    assert!(
        us == StatusCode::OK && decode_success::<ConnectionUnregisterResponse>(&ub).unregistered
    );
    let (_, after_b) = h
        .call::<()>(
            Method::GET,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    let after: NodeInfo = decode_success(&after_b);
    assert!(!after.available && after.system_info == Some(sys_info));

    let (ds, db) = h
        .call::<()>(
            Method::DELETE,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert!(
        ds == StatusCode::OK && decode_success::<DeleteComputerResponse>(&db).node_id == node_id
    );
    let (rereg, _) = h
        .conn_post(
            PATH_CONNECTION_REGISTER,
            &node_id,
            &alice_comp.credential.token,
            Some(&ConnectionRegisterRequest { system_info: None }),
        )
        .await;
    assert!(matches!(
        rereg,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ));
}

#[tokio::test]
async fn computer_reports_offline_until_wss_relay_reconnects_after_disconnect_or_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("connections.db");
    let storage = SqliteStorage::new(db_path.to_str().unwrap()).await.unwrap();
    run_device_migrations(storage.pool()).await.unwrap();

    let cloud_v1 = TestCloudAuth::start().await;
    let server_v1 = ConnectionsServer::new(
        ConnectionsStore::new(storage.pool().clone()),
        cloud_v1.service(),
        ConnectionsConfig::default(),
    );
    let shutdown_v1 = CancellationToken::new();
    let listener_v1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_v1 = listener_v1.local_addr().unwrap();
    let router_v1 = server_v1.router(shutdown_v1.clone());
    let stop_v1 = shutdown_v1.clone();
    let task_v1 = tokio::spawn(async move {
        axum::serve(listener_v1, router_v1)
            .with_graceful_shutdown(stop_v1.cancelled_owned())
            .await
            .unwrap();
    });
    let h1 = TestHarness::attach_server(
        addr_v1,
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        shutdown_v1.clone(),
        server_v1.directory().store().clone(),
        Some(cloud_v1),
    );

    let comp = h1.create_computer("alice-token", "Workstation").await;
    let node_id = comp.node.node_id.clone();

    // Register + heartbeat over HTTP without a WSS Relay socket -> must still be offline.
    let lease = h1
        .register_computer(&node_id, &comp.credential.token, Some(sample_system_info()))
        .await;
    let (hs, _) = h1
        .conn_post(
            PATH_CONNECTION_HEARTBEAT,
            &node_id,
            &lease.lease_token,
            Some(&ConnectionHeartbeatRequest {
                health: NodeHealth::Healthy,
            }),
        )
        .await;
    assert_eq!(hs, StatusCode::OK);

    let (_, b_no_ws) = h1
        .call::<()>(
            Method::GET,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert!(!decode_success::<NodeInfo>(&b_no_ws).available);

    // Connect WSS Relay -> becomes online.
    let host = h1
        .connect_host(
            "ws1",
            ConnectionAuth {
                node_id: node_id.clone(),
                token: lease.lease_token.clone(),
            },
        )
        .await;
    let (_, b_online) = h1
        .call::<()>(
            Method::GET,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert!(decode_success::<NodeInfo>(&b_online).available);

    // Disconnect WSS Relay -> immediately reports offline even while DB lease/heartbeat are fresh.
    host.disconnect.cancel();
    let _ = host.task.await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if !server_v1.directory().is_online(&node_id).await {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (_, b_list) = h1
        .call::<()>(
            Method::GET,
            "/v1/computers",
            Some("alice-token"),
            None,
            None,
        )
        .await;
    let listed: talos_types::ComputerListResponse = decode_success(&b_list);
    assert!(!listed.data[0].available);

    // Simulate process restart against the same SQLite store (still holding fresh lease & heartbeat).
    shutdown_v1.cancel();
    task_v1.await.unwrap();
    let cloud_v2 = TestCloudAuth::start().await;
    let server_v2 = ConnectionsServer::new(
        ConnectionsStore::new(storage.pool().clone()),
        cloud_v2.service(),
        ConnectionsConfig::default(),
    );
    let shutdown_v2 = CancellationToken::new();
    let listener_v2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_v2 = listener_v2.local_addr().unwrap();
    let router_v2 = server_v2.router(shutdown_v2.clone());
    let stop_v2 = shutdown_v2.clone();
    let task_v2 = tokio::spawn(async move {
        axum::serve(listener_v2, router_v2)
            .with_graceful_shutdown(stop_v2.cancelled_owned())
            .await
            .unwrap();
    });
    let h2 = TestHarness::attach_server(
        addr_v2,
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        shutdown_v2.clone(),
        server_v2.directory().store().clone(),
        Some(cloud_v2),
    );

    let (_, b_restart_get) = h2
        .call::<()>(
            Method::GET,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert!(!decode_success::<NodeInfo>(&b_restart_get).available);
    let (_, b_restart_list) = h2
        .call::<()>(
            Method::GET,
            "/v1/computers",
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert!(
        !decode_success::<talos_types::ComputerListResponse>(&b_restart_list).data[0].available
    );

    // Re-register + reconnect WSS Relay -> available becomes true again.
    let lease2 = h2
        .register_computer(&node_id, &comp.credential.token, Some(sample_system_info()))
        .await;
    let host2 = h2
        .connect_host(
            "ws2",
            ConnectionAuth {
                node_id: node_id.clone(),
                token: lease2.lease_token,
            },
        )
        .await;
    let (_, b_reconnected) = h2
        .call::<()>(
            Method::GET,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert!(decode_success::<NodeInfo>(&b_reconnected).available);

    host2.disconnect.cancel();
    let _ = host2.task.await;
    shutdown_v2.cancel();
    task_v2.await.unwrap();
}

#[tokio::test]
async fn verify_credential_is_read_only_preserves_active_lease_and_relay_and_rejects_invalid_states(
) {
    let h = TestHarness::start(ConnectionsConfig::default()).await;
    let comp = h.create_computer("alice-token", "VerifyBox").await;
    let node_id = comp.node.node_id.clone();
    let cred_token = comp.credential.token.clone();

    let lease = h.register_computer(&node_id, &cred_token, None).await;
    let (hs, _) = h
        .conn_post(
            PATH_CONNECTION_HEARTBEAT,
            &node_id,
            &lease.lease_token,
            Some(&ConnectionHeartbeatRequest {
                health: NodeHealth::Healthy,
            }),
        )
        .await;
    assert_eq!(hs, StatusCode::OK);

    let host = h
        .connect_host(
            "comp_a",
            ConnectionAuth {
                node_id: node_id.clone(),
                token: lease.lease_token.clone(),
            },
        )
        .await;

    let (before_get_s, before_get_b) = h
        .call::<()>(
            Method::GET,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert_eq!(before_get_s, StatusCode::OK);
    assert!(decode_success::<NodeInfo>(&before_get_b).available);

    let (before_relay_s, before_relay_b) = h
        .call::<()>(
            Method::GET,
            "/v1/workspace/info",
            Some("alice-token"),
            Some(&node_id),
            None,
        )
        .await;
    assert_eq!(before_relay_s, StatusCode::OK);
    assert_eq!(
        decode_success::<Value>(&before_relay_b)["computer"],
        "comp_a"
    );

    let before_stored = h.store.get_node(&node_id).await.unwrap().unwrap();
    assert!(before_stored.lease_token_hash.is_some());

    // (a) Valid credential verify succeeds with Cache-Control: no-store and zero side effects.
    let verify_resp = h
        .client
        .post(format!("{}{PATH_CONNECTION_VERIFY}", h.base_url))
        .header(HEADER_CONNECTION_NODE_ID, &node_id)
        .bearer_auth(&cred_token)
        .send()
        .await
        .unwrap();
    assert_eq!(verify_resp.status(), StatusCode::OK);
    assert_eq!(
        verify_resp
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let verify_bytes = verify_resp.bytes().await.unwrap();
    let verified: ConnectionVerifyResponse = decode_success(&verify_bytes);
    assert_eq!(
        verified,
        ConnectionVerifyResponse {
            valid: true,
            node_id: node_id.clone(),
            owner_user_id: "alice".to_owned(),
        }
    );

    let after_stored = h.store.get_node(&node_id).await.unwrap().unwrap();
    assert_eq!(
        after_stored.lease_token_hash,
        before_stored.lease_token_hash
    );
    assert_eq!(
        after_stored.lease_expires_at,
        before_stored.lease_expires_at
    );
    assert_eq!(
        after_stored.last_heartbeat_at,
        before_stored.last_heartbeat_at
    );
    assert_eq!(after_stored.updated_at, before_stored.updated_at);

    let (after_get_s, after_get_b) = h
        .call::<()>(
            Method::GET,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert_eq!(after_get_s, StatusCode::OK);
    assert!(decode_success::<NodeInfo>(&after_get_b).available);

    // Existing lease token still works for heartbeat and existing WSS Relay socket still forwards.
    let (hb_after_s, _) = h
        .conn_post(
            PATH_CONNECTION_HEARTBEAT,
            &node_id,
            &lease.lease_token,
            Some(&ConnectionHeartbeatRequest {
                health: NodeHealth::Healthy,
            }),
        )
        .await;
    assert_eq!(hb_after_s, StatusCode::OK);

    let (after_relay_s, after_relay_b) = h
        .call::<()>(
            Method::GET,
            "/v1/workspace/info",
            Some("alice-token"),
            Some(&node_id),
            None,
        )
        .await;
    assert_eq!(after_relay_s, StatusCode::OK);
    assert_eq!(
        decode_success::<Value>(&after_relay_b)["computer"],
        "comp_a"
    );

    // (b) Rejection cases: wrong credential -> 401, unknown node -> 401.
    let (wrong_s, _) = h
        .conn_post::<()>(
            PATH_CONNECTION_VERIFY,
            &node_id,
            "wrong-credential-token",
            None,
        )
        .await;
    assert_eq!(wrong_s, StatusCode::UNAUTHORIZED);

    let (unknown_s, _) = h
        .conn_post::<()>(PATH_CONNECTION_VERIFY, "missing-node-id", &cred_token, None)
        .await;
    assert_eq!(unknown_s, StatusCode::UNAUTHORIZED);

    // Disabled computer -> 403 Forbidden.
    let (dis_s, _) = h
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
    assert_eq!(dis_s, StatusCode::OK);
    let (verify_dis_s, _) = h
        .conn_post::<()>(PATH_CONNECTION_VERIFY, &node_id, &cred_token, None)
        .await;
    assert_eq!(verify_dis_s, StatusCode::FORBIDDEN);

    // Re-enable, then expire credential -> 410 Gone.
    let (en_s, _) = h
        .call(
            Method::PUT,
            &format!("/v1/computers/{node_id}/status"),
            Some("alice-token"),
            None,
            Some(&SetComputerStatusRequest {
                node_id: node_id.clone(),
                status: NodeStatus::Enabled,
            }),
        )
        .await;
    assert_eq!(en_s, StatusCode::OK);
    sqlx::query("UPDATE agent_nodes SET credential_expires_at = ? WHERE node_id = ?")
        .bind(chrono::Utc::now().timestamp() - 10)
        .bind(&node_id)
        .execute(h.store.pool())
        .await
        .unwrap();
    let (exp_s, _) = h
        .conn_post::<()>(PATH_CONNECTION_VERIFY, &node_id, &cred_token, None)
        .await;
    assert_eq!(exp_s, StatusCode::GONE);

    // Deleted/revoked computer -> 401 Unauthorized.
    let (del_s, _) = h
        .call::<()>(
            Method::DELETE,
            &format!("/v1/computers/{node_id}"),
            Some("alice-token"),
            None,
            None,
        )
        .await;
    assert_eq!(del_s, StatusCode::OK);
    let (revoked_s, _) = h
        .conn_post::<()>(PATH_CONNECTION_VERIFY, &node_id, &cred_token, None)
        .await;
    assert_eq!(revoked_s, StatusCode::UNAUTHORIZED);

    host.disconnect.cancel();
    let _ = host.task.await;
}

#[tokio::test]
async fn create_computer_validates_endpoint_display_name_conflicts_and_owner_with_zero_orphan_rows()
{
    let h = TestHarness::start(ConnectionsConfig::default()).await;
    let expires_at = chrono::Utc::now().timestamp() + 3600;

    let row_count = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM agent_nodes")
            .fetch_one(h.store.pool())
            .await
            .unwrap()
    };

    // (a) Non-null endpoint rejected with InvalidRequest and zero DB rows created.
    for endpoint in ["https://remote.example.com", ""] {
        let (status, bytes) = h
            .call(
                Method::POST,
                "/v1/computers",
                Some("alice-token"),
                None,
                Some(&serde_json::json!({
                    "displayName": "Endpoint Reject",
                    "endpoint": endpoint,
                    "ownerUserId": null,
                    "credentialExpiresAt": expires_at,
                })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(matches!(
            serde_json::from_slice::<ApiResponse<CreatedNode>>(&bytes).unwrap(),
            ApiResponse::Error { error } if error.code == ErrorCode::InvalidRequest
        ));
        assert_eq!(row_count().await, 0);
    }

    // (b) display_name with leading/trailing spaces succeeds, normalizes, and delivers one-time credential.
    let (ok_status, ok_bytes) = h
        .call(
            Method::POST,
            "/v1/computers",
            Some("alice-token"),
            None,
            Some(&CreateNodeRequest {
                display_name: "  Studio Box  ".into(),
                owner_user_id: None,
                credential_expires_at: expires_at,
            }),
        )
        .await;
    assert_eq!(ok_status, StatusCode::OK);
    let created: CreatedNode = decode_success(&ok_bytes);
    assert_eq!(created.node.display_name, "Studio Box");
    assert_eq!(created.credential.node_id, created.node.node_id);
    assert!(!created.credential.token.is_empty());
    assert_eq!(row_count().await, 1);

    let (verify_status, _) = h
        .conn_post::<()>(
            PATH_CONNECTION_VERIFY,
            &created.node.node_id,
            &created.credential.token,
            None,
        )
        .await;
    assert_eq!(verify_status, StatusCode::OK);

    // (c) Duplicate display_name conflict creates zero extra rows.
    let (dup_status, dup_bytes) = h
        .call(
            Method::POST,
            "/v1/computers",
            Some("alice-token"),
            None,
            Some(&CreateNodeRequest {
                display_name: "  studio box  ".into(),
                owner_user_id: None,
                credential_expires_at: expires_at,
            }),
        )
        .await;
    assert_eq!(dup_status, StatusCode::CONFLICT);
    assert!(matches!(
        serde_json::from_slice::<ApiResponse<CreatedNode>>(&dup_bytes).unwrap(),
        ApiResponse::Error { error } if error.code == ErrorCode::AlreadyExists
    ));
    assert_eq!(row_count().await, 1);

    // (d) Mismatched owner never leaks credentials and creates zero extra rows.
    let (owner_status, owner_bytes) = h
        .call(
            Method::POST,
            "/v1/computers",
            Some("alice-token"),
            None,
            Some(&CreateNodeRequest {
                display_name: "Other Owner".into(),
                owner_user_id: Some("bob".into()),
                credential_expires_at: expires_at,
            }),
        )
        .await;
    assert_eq!(owner_status, StatusCode::FORBIDDEN);
    assert!(matches!(
        serde_json::from_slice::<ApiResponse<CreatedNode>>(&owner_bytes).unwrap(),
        ApiResponse::Error { error } if error.code == ErrorCode::PermissionDenied
    ));
    assert_eq!(row_count().await, 1);
}

#[tokio::test]
async fn replacement_host_restarts_only_uncommitted_idle_drains() {
    let db = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_route_migrations(db.pool()).await.unwrap();
    let store = ConnectionsStore::new(db.pool().clone());
    sqlx::raw_sql(
        "INSERT INTO computer_route_bindings
         (node_id,owner_user_id,revision,allocation_id,allocation_name,state,connector_incarnation,activity_generation,created_at,updated_at)
         VALUES ('mac','alice',1,'a','test','draining','old',30,1,1);
         INSERT INTO computer_route_cleanup_jobs
         (job_id,node_id,owner_user_id,revision,allocation_id,allocation_name,reason,state,cutoff_at,created_at,updated_at)
         VALUES ('j','mac','alice',1,'a','test','planned_shutdown','draining_host',1,1,1);"
    ).execute(db.pool()).await.unwrap();
    let binding = store.get_route_binding("mac").await.unwrap().unwrap();
    assert!(!store.restart_idle_drain(&binding, 2).await.unwrap());
    sqlx::query("UPDATE computer_route_cleanup_jobs SET reason='idle_experiment'")
        .execute(db.pool())
        .await
        .unwrap();
    assert!(store.restart_idle_drain(&binding, 3).await.unwrap());
    assert!(!store.restart_idle_drain(&binding, 4).await.unwrap());
    assert_eq!(
        store.get_route_binding("mac").await.unwrap().unwrap().state,
        RouteBindingState::Starting
    );
    assert!(store
        .get_active_cleanup_job("mac", 1)
        .await
        .unwrap()
        .is_none());
    for (instance, generation, expected) in [
        ("new", 1, true),
        ("new", 30, true),
        ("new", 1, false),
        ("next", 1, true),
    ] {
        let ready = store
            .publish_route_binding_readiness("alice", "mac", 1, "a", instance, true, 5)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready.last_activity_at, Some(5));
        assert_eq!(
            store
                .update_route_binding_activity("alice", "mac", 1, generation, 0, 0, 5)
                .await
                .unwrap(),
            expected
        );
    }
}

#[tokio::test]
async fn offline_cleanup_rechecks_the_lease_before_claiming_provider_deletion() {
    let h = TestHarness::start(ConnectionsConfig::default()).await;
    let db = h.store.pool();
    run_route_migrations(db).await.unwrap();
    let mac = h.create_computer("alice-token", "mac").await;
    let id = &mac.node.node_id;
    sqlx::query("INSERT INTO computer_route_bindings
        (node_id,owner_user_id,revision,allocation_id,allocation_name,state,recovery_capable,active_work_count,created_at,updated_at)
        VALUES (?,'alice',1,'a','test','ready',1,1,1,1)")
        .bind(id).execute(db).await.unwrap();
    h.register_computer(id, &mac.credential.token, None).await;
    let now = chrono::Utc::now().timestamp();
    let binding = h.store.get_route_binding(id).await.unwrap().unwrap();
    assert!(!h
        .store
        .observe_expired_binding(&binding, now)
        .await
        .unwrap());
    sqlx::query("UPDATE agent_nodes SET lease_expires_at=? WHERE node_id=?")
        .bind(now - 1)
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    assert!(h
        .store
        .observe_expired_binding(&binding, now)
        .await
        .unwrap());
    let offline = h.store.get_route_binding(id).await.unwrap().unwrap();
    assert_eq!(offline.disconnected_since, Some(now));
    assert_eq!(offline.active_work_count, 0);
    sqlx::query("INSERT INTO computer_route_cleanup_jobs
        (job_id,node_id,owner_user_id,revision,allocation_id,allocation_name,reason,state,cutoff_at,created_at,updated_at)
        VALUES ('j',?,'alice',1,'a','test','disconnected_timeout','pending',?,?,?)")
        .bind(id).bind(now).bind(now).bind(now).execute(db).await.unwrap();
    h.register_computer(id, &mac.credential.token, None).await;
    assert!(matches!(
        h.store
            .claim_cleanup_job("j", false, CleanupJobState::DeletingProvider, now, now)
            .await
            .unwrap(),
        ClaimCleanupResult::CancelledHostReturned
    ));
}
