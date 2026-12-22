use super::*;

#[tokio::test]
async fn health_and_capabilities_match_frontend_control_plane_contract() {
    let h = TestHarness::start(ConnectionsConfig {
        preview_base_url: None,
        callback_origin: None,
        cloud_auth_url: Some("https://auth.example.test".into()),
        auth_disabled: false,
    })
    .await;

    let (status, bytes) = h.call::<()>(Method::GET, "/health", None, None, None).await;
    assert_eq!(status, StatusCode::OK);
    let health: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(health["status"], "healthy");
    assert_eq!(health["service"], "talos-connections");
    assert_eq!(health["auth_enabled"], true);
    assert_eq!(health["cloud_auth_url"], "https://auth.example.test");
    assert!(health.get("data").is_none());
    chrono::DateTime::parse_from_rfc3339(health["timestamp"].as_str().unwrap()).unwrap();

    let (cap_status, cap_bytes) = h
        .call::<()>(Method::GET, "/v1/capabilities", None, None, None)
        .await;
    assert_eq!(cap_status, StatusCode::OK);
    let caps: ServerCapabilities = decode_success(&cap_bytes);
    assert!(caps.relay);
}

#[tokio::test]
async fn auth_and_user_endpoints_match_gateway_http_contract() {
    use axum::{routing::post, Json, Router};

    let polls = Arc::new(AtomicUsize::new(0));
    let polls_state = Arc::clone(&polls);
    let cloud_app = Router::new()
        .route(
            "/v1/auth/device/start",
            post(|| async {
                Json(json!({
                    "session_id": "login-1",
                    "device_code": "device-1",
                    "user_code": "ABCD-EFGH",
                    "verification_uri": "https://auth.example.test/device",
                    "verification_uri_complete": "https://auth.example.test/device/ABCD-EFGH",
                    "expires_at_ms": CloudSessionCache::now_ms() + 60_000,
                    "interval_ms": 1500
                }))
            }),
        )
        .route(
            "/v1/auth/device/poll",
            post(move || {
                let polls_state = Arc::clone(&polls_state);
                async move {
                    if polls_state.fetch_add(1, Ordering::SeqCst) == 0 {
                        return Json(json!({ "status": "pending", "interval_ms": 1500 }));
                    }
                    Json(json!({
                        "status": "approved",
                        "auth": {
                            "access_token": "cloud-access-token",
                            "token_type": "Bearer",
                            "expires_at_ms": CloudSessionCache::now_ms() + 60_000,
                            "user": {
                                "user_id": "alice",
                                "username": "alice",
                                "email": "alice@example.test",
                                "role": "user",
                                "type": "pro",
                                "status": "active",
                                "email_verified": true,
                                "set_password_required": false,
                                "disabled": false,
                                "created_at_ms": 100,
                                "updated_at_ms": 200
                            },
                            "capabilities": { "is_admin": false, "role": "user", "scopes": [] }
                        }
                    }))
                }
            }),
        )
        .route(
            "/v1/auth/device/cancel",
            post(|| async { Json(json!({ "status": "denied" })) }),
        )
        .route(
            "/v1/auth/introspect",
            post(|| async {
                Json(json!({
                    "active": true,
                    "user": {
                        "user_id": "alice",
                        "username": "alice",
                        "email": "alice@example.test",
                        "role": "user",
                        "type": "pro",
                        "status": "active"
                    },
                    "capabilities": { "is_admin": false, "role": "user", "scopes": [] },
                    "entitlement": { "can_use": true, "plan": "pro", "reason": null },
                    "expires_at_ms": null
                }))
            }),
        )
        .route(
            "/v1/auth/logout",
            post(|| async { Json(json!({ "success": true })) }),
        );

    let cloud_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cloud_addr = cloud_listener.local_addr().unwrap();
    let cloud_url = format!("http://{cloud_addr}");
    let cloud_shutdown = CancellationToken::new();
    let cloud_stop = cloud_shutdown.clone();
    tokio::spawn(async move {
        axum::serve(cloud_listener, cloud_app)
            .with_graceful_shutdown(cloud_stop.cancelled_owned())
            .await
            .unwrap();
    });

    let home = tempfile::tempdir().unwrap();
    let cache = CloudSessionCacheManager::for_talos_home(home.path());
    let cloud_login = Arc::new(CloudLoginService::new(&cloud_url, cache));
    let cloud_auth = Arc::new(CloudAuthService::new(&cloud_url));
    let h = TestHarness::start_with(
        ConnectionsConfig::default(),
        cloud_auth,
        Some(cloud_login),
        None,
    )
    .await;

    let (unauth_user, _) = h
        .call::<()>(Method::GET, "/v1/user", None, None, None)
        .await;
    assert_eq!(unauth_user, StatusCode::UNAUTHORIZED);

    let (unauth_logout, _) = h
        .call::<()>(Method::POST, "/v1/auth/logout", None, None, None)
        .await;
    assert_eq!(unauth_logout, StatusCode::UNAUTHORIZED);

    let start_req = CloudLoginStartRequest {
        client_name: "Talos Web".into(),
        client_kind: CloudLoginClientKind::Web,
    };
    let (start_status, start_bytes) = h
        .call(
            Method::POST,
            "/v1/auth/login/start",
            None,
            None,
            Some(&start_req),
        )
        .await;
    assert_eq!(start_status, StatusCode::OK);
    let started: CloudLoginStartResponse = decode_success(&start_bytes);
    assert_eq!(started.login_id, "login-1");

    let (pending_status, pending_bytes) = h
        .call::<()>(
            Method::GET,
            "/v1/auth/login/status?login_id=login-1",
            None,
            None,
            None,
        )
        .await;
    assert_eq!(pending_status, StatusCode::OK);
    assert!(matches!(
        decode_success::<CloudLoginStatusResponse>(&pending_bytes),
        CloudLoginStatusResponse::Pending { interval_ms: 1500 }
    ));

    let (auth_status, auth_bytes) = h
        .call::<()>(
            Method::GET,
            "/v1/auth/login/status?login_id=login-1",
            None,
            None,
            None,
        )
        .await;
    assert_eq!(auth_status, StatusCode::OK);
    let token = match decode_success::<CloudLoginStatusResponse>(&auth_bytes) {
        CloudLoginStatusResponse::Authenticated {
            access_token, user, ..
        } => {
            assert_eq!(user.user_id, "alice");
            access_token
        }
        other => panic!("expected authenticated status, got {other:?}"),
    };

    let (user_status, user_bytes) = h
        .call::<()>(Method::GET, "/v1/user", Some(&token), None, None)
        .await;
    assert_eq!(user_status, StatusCode::OK);
    let current_user: UserCurrentResponse = decode_success(&user_bytes);
    assert_eq!(current_user.user.user_id, "alice");
    assert_eq!(current_user.user.username, "alice");

    let (logout_status, logout_bytes) = h
        .call::<()>(Method::POST, "/v1/auth/logout", Some(&token), None, None)
        .await;
    assert_eq!(logout_status, StatusCode::OK);
    assert!(decode_success::<AuthLogoutResponse>(&logout_bytes).success);

    let (start2_status, _) = h
        .call(
            Method::POST,
            "/v1/auth/login/start",
            None,
            None,
            Some(&start_req),
        )
        .await;
    assert_eq!(start2_status, StatusCode::OK);
    let cancel_req = CloudLoginCancelRequest {
        login_id: "login-1".into(),
    };
    let (cancel_status, cancel_bytes) = h
        .call(
            Method::POST,
            "/v1/auth/login/cancel",
            None,
            None,
            Some(&cancel_req),
        )
        .await;
    assert_eq!(cancel_status, StatusCode::OK);
    assert!(decode_success::<CloudLoginCancelResponse>(&cancel_bytes).success);

    cloud_shutdown.cancel();
}

#[tokio::test]
async fn webui_static_serving_falls_back_to_index_while_preserving_api_and_relay_routing() {
    let root = tempfile::tempdir().unwrap();
    let webui = root.path().join("webui");
    let assets = webui.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(webui.join("index.html"), "<html>spa-root</html>").unwrap();
    std::fs::write(assets.join("app.js"), "console.log('ok');").unwrap();
    std::fs::write(root.path().join("secret.txt"), "top-secret").unwrap();

    let h = TestHarness::start_with(
        ConnectionsConfig::default(),
        Arc::new(TestAuthService),
        None,
        Some(webui),
    )
    .await;

    let (s_root, b_root) = h.call::<()>(Method::GET, "/", None, None, None).await;
    assert_eq!(s_root, StatusCode::OK);
    assert_eq!(b_root, b"<html>spa-root</html>");

    let (s_asset, b_asset) = h
        .call::<()>(Method::GET, "/assets/app.js", None, None, None)
        .await;
    assert_eq!(s_asset, StatusCode::OK);
    assert_eq!(b_asset, b"console.log('ok');");

    let (s_spa, b_spa) = h
        .call::<()>(Method::GET, "/computers/123", None, None, None)
        .await;
    assert_eq!(s_spa, StatusCode::OK);
    assert_eq!(b_spa, b"<html>spa-root</html>");

    for traversal in ["/%2e%2e/secret.txt", "/assets/%2e%2e/%2e%2e/secret.txt"] {
        let addr = h.addr;
        let path = traversal.to_string();
        let (s_trav, b_trav) = tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut stream = std::net::TcpStream::connect(addr).unwrap();
            write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).unwrap();
            let text = String::from_utf8_lossy(&raw);
            let status_code: u16 = text
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|code| code.parse().ok())
                .unwrap();
            let body = raw
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|idx| raw[idx + 4..].to_vec())
                .unwrap_or_default();
            (StatusCode::from_u16(status_code).unwrap(), body)
        })
        .await
        .unwrap();
        assert_eq!(s_trav, StatusCode::BAD_REQUEST);
        assert_ne!(b_trav, b"top-secret");
    }

    let (s_v1, _) = h
        .call::<()>(Method::GET, "/v1/unknown", None, None, None)
        .await;
    assert_eq!(s_v1, StatusCode::BAD_REQUEST);

    let comp = h.create_computer("alice-token", "WebUI-Relay-Test").await;
    let lease = h
        .register_computer(&comp.node.node_id, &comp.credential.token, None)
        .await;
    let _host = h
        .connect_host(
            "webui_relay",
            ConnectionAuth {
                node_id: comp.node.node_id.clone(),
                token: lease.lease_token,
            },
        )
        .await;

    let (s_relay, b_relay) = h
        .call::<()>(
            Method::GET,
            "/index.html",
            Some("alice-token"),
            Some(&comp.node.node_id),
            None,
        )
        .await;
    assert_eq!(s_relay, StatusCode::NOT_FOUND);
    assert_eq!(b_relay, b"not found");
}

#[tokio::test]
async fn inspect_database_read_only_rejects_legacy_delete_mode_db_without_modifying_bytes_or_creating_wal(
) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy-connections.db");
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Delete),
    )
    .await
    .unwrap();
    sqlx::query("CREATE TABLE sessions (session_id TEXT PRIMARY KEY)")
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();

    let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
    let shm_path = PathBuf::from(format!("{}-shm", db_path.display()));
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());

    let bytes_before = std::fs::read(&db_path).unwrap();
    let hash_before: [u8; 32] = Sha256::digest(&bytes_before).into();

    let err = inspect_database_read_only(&db_path).await.unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    let bytes_after = std::fs::read(&db_path).unwrap();
    let hash_after: [u8; 32] = Sha256::digest(&bytes_after).into();
    assert_eq!(hash_before, hash_after);
    assert_eq!(bytes_before, bytes_after);
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());
}

#[tokio::test]
async fn inspect_database_read_only_rejects_legacy_versions_and_allows_fresh_db() {
    let dir = tempfile::tempdir().unwrap();
    assert!(inspect_database_read_only(&dir.path().join("missing.db"))
        .await
        .is_ok());

    let versioned_path = dir.path().join("versioned.db");
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&versioned_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Delete),
    )
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 1")
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    assert_eq!(
        inspect_database_read_only(&versioned_path)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::Conflict
    );

    let ledger_path = dir.path().join("ledger.db");
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&ledger_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Delete),
    )
    .await
    .unwrap();
    sqlx::query("CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY)")
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    assert_eq!(
        inspect_database_read_only(&ledger_path)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::Conflict
    );

    let fresh_path = dir.path().join("fresh.db");
    let storage = SqliteStorage::new(fresh_path.to_str().unwrap())
        .await
        .unwrap();
    run_migrations(storage.pool()).await.unwrap();
    storage.pool().close().await;
    assert!(inspect_database_read_only(&fresh_path).await.is_ok());
}
