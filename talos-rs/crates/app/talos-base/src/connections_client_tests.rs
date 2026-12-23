use super::*;

use std::sync::{Arc, Mutex};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use talos_error::ApiError;
use talos_types::{NodeOperatingSystem, NodeSystemInfo};

#[derive(Clone, Default)]
struct RecordedRequests {
    entries: Arc<Mutex<Vec<RecordedRequest>>>,
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    path: String,
    node_id: Option<String>,
    authorization: Option<String>,
}

impl RecordedRequests {
    fn record(&self, path: &str, headers: &HeaderMap) {
        let node_id = headers
            .get(HEADER_CONNECTION_NODE_ID)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let authorization = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        self.entries.lock().unwrap().push(RecordedRequest {
            path: path.to_owned(),
            node_id,
            authorization,
        });
    }

    fn take(&self) -> Vec<RecordedRequest> {
        std::mem::take(&mut *self.entries.lock().unwrap())
    }
}

async fn spawn_test_server(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (endpoint, handle)
}

fn sample_lease_response(lease_token: &str, expires_at: i64) -> ConnectionLeaseResponse {
    ConnectionLeaseResponse {
        node_id: "node-123".into(),
        owner_user_id: "user-456".into(),
        lease_token: lease_token.into(),
        lease_expires_at: expires_at,
        heartbeat_interval_secs: 15,
        renew_before_secs: 45,
    }
}

#[tokio::test]
async fn lifecycle_endpoints_happy_paths_send_expected_headers_and_bodies() {
    let recorded = RecordedRequests::default();
    let observed_system_info = Arc::new(Mutex::new(None::<Option<NodeSystemInfo>>));
    let observed_health = Arc::new(Mutex::new(None::<NodeHealth>));

    let system_info_capture = Arc::clone(&observed_system_info);
    let health_capture = Arc::clone(&observed_health);

    let router = Router::new()
        .route(
            PATH_CONNECTION_REGISTER,
            post({
                let system_info_capture = Arc::clone(&system_info_capture);
                move |State(state): State<RecordedRequests>,
                      headers: HeaderMap,
                      Json(body): Json<ConnectionRegisterRequest>| {
                    let system_info_capture = Arc::clone(&system_info_capture);
                    async move {
                        state.record(PATH_CONNECTION_REGISTER, &headers);
                        *system_info_capture.lock().unwrap() = Some(body.system_info);
                        Json(ApiResponse::success(sample_lease_response(
                            "lease-tok-1",
                            1000,
                        )))
                    }
                }
            }),
        )
        .route(
            PATH_CONNECTION_RENEW_LEASE,
            post(
                |State(state): State<RecordedRequests>, headers: HeaderMap| async move {
                    state.record(PATH_CONNECTION_RENEW_LEASE, &headers);
                    Json(ApiResponse::success(sample_lease_response(
                        "lease-tok-2",
                        2000,
                    )))
                },
            ),
        )
        .route(
            PATH_CONNECTION_HEARTBEAT,
            post({
                let health_capture = Arc::clone(&health_capture);
                move |State(state): State<RecordedRequests>,
                      headers: HeaderMap,
                      Json(body): Json<ConnectionHeartbeatRequest>| {
                    let health_capture = Arc::clone(&health_capture);
                    async move {
                        state.record(PATH_CONNECTION_HEARTBEAT, &headers);
                        *health_capture.lock().unwrap() = Some(body.health);
                        Json(ApiResponse::success(ConnectionHeartbeatResponse {
                            lease_expires_at: 2050,
                        }))
                    }
                }
            }),
        )
        .route(
            PATH_CONNECTION_UNREGISTER,
            post(
                |State(state): State<RecordedRequests>, headers: HeaderMap| async move {
                    state.record(PATH_CONNECTION_UNREGISTER, &headers);
                    Json(ApiResponse::success(ConnectionUnregisterResponse {
                        unregistered: true,
                    }))
                },
            ),
        )
        .with_state(recorded.clone());

    let (endpoint, server) = spawn_test_server(router).await;
    let client = ConnectionsClient::new(&format!("{endpoint}/"), None).unwrap();

    let credential = ConnectionAuth {
        node_id: "node-123".into(),
        token: "reg-secret".into(),
    };
    let system_info = NodeSystemInfo {
        os: NodeOperatingSystem::Linux,
        os_version: Some("6.8".into()),
        architecture: "x86_64".into(),
        hostname: Some("worker-box".into()),
        cpu_model: None,
        logical_cpu_count: 8,
        memory_bytes: 16 * 1024 * 1024 * 1024,
        board_model: None,
        network_interfaces: vec![],
        graphics: vec![],
        worker_version: "0.1.0".into(),
    };

    let registered = client
        .register(
            &credential,
            ConnectionRegisterRequest {
                system_info: Some(system_info.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(registered.node_id, "node-123");
    assert_eq!(registered.owner_user_id, "user-456");
    assert_eq!(registered.lease_token, "lease-tok-1");
    assert_eq!(registered.lease_expires_at, 1000);
    assert_eq!(registered.heartbeat_interval_secs, 15);
    assert_eq!(registered.renew_before_secs, 45);
    assert_eq!(
        observed_system_info
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .as_ref(),
        Some(&system_info)
    );

    let lease = ConnectionAuth {
        node_id: registered.node_id,
        token: registered.lease_token,
    };
    let renewed = client.renew_lease(&lease).await.unwrap();
    assert_eq!(renewed.lease_token, "lease-tok-2");
    assert_eq!(renewed.lease_expires_at, 2000);

    let updated_lease = ConnectionAuth {
        node_id: renewed.node_id,
        token: renewed.lease_token,
    };
    let heartbeat = client
        .heartbeat(&updated_lease, NodeHealth::Healthy)
        .await
        .unwrap();
    assert_eq!(
        heartbeat,
        ConnectionHeartbeatResponse {
            lease_expires_at: 2050
        }
    );
    assert_eq!(*observed_health.lock().unwrap(), Some(NodeHealth::Healthy));

    let unregistered = client.unregister(&updated_lease).await.unwrap();
    assert_eq!(
        unregistered,
        ConnectionUnregisterResponse { unregistered: true }
    );

    let requests = recorded.take();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].path, PATH_CONNECTION_REGISTER);
    assert_eq!(requests[0].node_id.as_deref(), Some("node-123"));
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer reg-secret")
    );

    assert_eq!(requests[1].path, PATH_CONNECTION_RENEW_LEASE);
    assert_eq!(requests[1].node_id.as_deref(), Some("node-123"));
    assert_eq!(
        requests[1].authorization.as_deref(),
        Some("Bearer lease-tok-1")
    );

    assert_eq!(requests[2].path, PATH_CONNECTION_HEARTBEAT);
    assert_eq!(requests[2].node_id.as_deref(), Some("node-123"));
    assert_eq!(
        requests[2].authorization.as_deref(),
        Some("Bearer lease-tok-2")
    );

    assert_eq!(requests[3].path, PATH_CONNECTION_UNREGISTER);
    assert_eq!(requests[3].node_id.as_deref(), Some("node-123"));
    assert_eq!(
        requests[3].authorization.as_deref(),
        Some("Bearer lease-tok-2")
    );

    server.abort();
}

#[tokio::test]
async fn api_error_responses_preserve_error_codes() {
    let router = Router::new()
        .route(
            PATH_CONNECTION_REGISTER,
            post(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(ApiResponse::<ConnectionLeaseResponse>::error(
                        ApiError::with_message(ErrorCode::Unauthenticated, "Invalid credential"),
                    )),
                )
            }),
        )
        .route(
            PATH_CONNECTION_RENEW_LEASE,
            post(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(ApiResponse::<ConnectionLeaseResponse>::error(
                        ApiError::with_message(ErrorCode::PermissionDenied, "Node disabled"),
                    )),
                )
            }),
        )
        .route(
            PATH_CONNECTION_HEARTBEAT,
            post(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(ApiResponse::<ConnectionHeartbeatResponse>::error(
                        ApiError::with_message(
                            ErrorCode::ServiceUnavailable,
                            "Control plane unavailable",
                        ),
                    )),
                )
            }),
        );

    let (endpoint, server) = spawn_test_server(router).await;
    let client = ConnectionsClient::new(&endpoint, None).unwrap();
    let auth = ConnectionAuth {
        node_id: "node-123".into(),
        token: "secret".into(),
    };

    let Err(unauthenticated) = client
        .register(&auth, ConnectionRegisterRequest::default())
        .await
    else {
        panic!("expected unauthenticated error");
    };
    assert!(unauthenticated.is_code(ErrorCode::Unauthenticated));

    let Err(permission_denied) = client.renew_lease(&auth).await else {
        panic!("expected permission denied error");
    };
    assert!(permission_denied.is_code(ErrorCode::PermissionDenied));

    let Err(unavailable) = client.heartbeat(&auth, NodeHealth::Degraded).await else {
        panic!("expected service unavailable error");
    };
    assert!(unavailable.is_code(ErrorCode::ServiceUnavailable));

    server.abort();
}

#[tokio::test]
async fn non_json_http_errors_and_empty_credentials_map_cleanly() {
    let router = Router::new()
        .route(
            PATH_CONNECTION_REGISTER,
            post(|| async { StatusCode::UNAUTHORIZED.into_response() }),
        )
        .route(
            PATH_CONNECTION_RENEW_LEASE,
            post(|| async { StatusCode::FORBIDDEN.into_response() }),
        )
        .route(
            PATH_CONNECTION_HEARTBEAT,
            post(|| async { StatusCode::NOT_FOUND.into_response() }),
        )
        .route(
            PATH_CONNECTION_UNREGISTER,
            post(|| async {
                (StatusCode::BAD_GATEWAY, "<html>bad gateway</html>").into_response()
            }),
        );

    let (endpoint, server) = spawn_test_server(router).await;
    let client = ConnectionsClient::new(&endpoint, None).unwrap();
    let auth = ConnectionAuth {
        node_id: "node-123".into(),
        token: "secret".into(),
    };

    let Err(err) = client
        .register(&auth, ConnectionRegisterRequest::default())
        .await
    else {
        panic!("expected 401 error");
    };
    assert!(err.is_code(ErrorCode::Unauthenticated));

    let Err(err) = client.renew_lease(&auth).await else {
        panic!("expected 403 error");
    };
    assert!(err.is_code(ErrorCode::PermissionDenied));

    let err = client
        .heartbeat(&auth, NodeHealth::Unknown)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ResourceNotFound));

    let err = client.unregister(&auth).await.unwrap_err();
    assert!(err.is_code(ErrorCode::ServiceUnavailable));

    let empty_node = ConnectionAuth {
        node_id: "".into(),
        token: "secret".into(),
    };
    let Err(err) = client
        .register(&empty_node, ConnectionRegisterRequest::default())
        .await
    else {
        panic!("expected empty node_id rejection");
    };
    assert!(err.is_code(ErrorCode::Unauthenticated));

    let empty_token = ConnectionAuth {
        node_id: "node-123".into(),
        token: "".into(),
    };
    let Err(err) = client.renew_lease(&empty_token).await else {
        panic!("expected empty token rejection");
    };
    assert!(err.is_code(ErrorCode::Unauthenticated));

    server.abort();
}

#[test]
fn endpoint_validation_enforces_https_and_rejects_unsafe_url_parts() {
    assert_eq!(
        validate_endpoint("https://talos.example/").unwrap(),
        "https://talos.example"
    );
    assert_eq!(
        validate_endpoint("https://talos.example/base/").unwrap(),
        "https://talos.example/base"
    );
    assert_eq!(
        validate_endpoint("http://127.0.0.1:8080/").unwrap(),
        "http://127.0.0.1:8080"
    );
    assert_eq!(
        validate_endpoint("http://[::1]:8080").unwrap(),
        "http://[::1]:8080"
    );
    assert_eq!(
        validate_endpoint("http://localhost:8080").unwrap(),
        "http://localhost:8080"
    );

    for invalid in [
        "http://talos.example",
        "https://user:password@talos.example",
        "https://user@talos.example",
        "https://talos.example?token=secret",
        "https://talos.example#fragment",
        "not-a-url",
    ] {
        let err = ConnectionsClient::new(invalid, None).unwrap_err();
        assert!(
            err.is_code(ErrorCode::InvalidRequest),
            "expected InvalidRequest for {invalid}, got {:?}",
            err.error_code()
        );
    }
}

fn sample_node_info(
    node_id: &str,
    display_name: &str,
    status: talos_types::NodeStatus,
) -> NodeInfo {
    NodeInfo {
        node_id: node_id.into(),
        display_name: display_name.into(),
        mode: talos_types::NodeMode::Remote,
        endpoint: None,
        status,
        health: NodeHealth::Healthy,
        lease_expires_at: Some(2000),
        last_heartbeat_at: Some(1500),
        created_at: 1000,
        updated_at: 1500,
        owner_user_id: Some("user-456".into()),
        available: true,
        credential_expires_at: Some(5000),
        system_info: None,
    }
}

#[tokio::test]
async fn computer_management_endpoints_encode_routes_queries_and_bearer_auth() {
    use axum::{
        extract::{Path, Query, RawQuery},
        routing::{get, patch, put},
    };
    use talos_types::{NodeMode, NodeStatus};

    let recorded_queries = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let recorded_paths = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));

    let q_capture = Arc::clone(&recorded_queries);
    let p_capture = Arc::clone(&recorded_paths);

    let router = Router::new()
        .route(
            "/v1/computers",
            get({
                let q_capture = Arc::clone(&q_capture);
                let p_capture = Arc::clone(&p_capture);
                move |headers: HeaderMap,
                      RawQuery(raw_query): RawQuery,
                      Query(req): Query<ComputerListRequest>| {
                    let q_capture = Arc::clone(&q_capture);
                    let p_capture = Arc::clone(&p_capture);
                    async move {
                        let auth = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        p_capture.lock().unwrap().push(("/v1/computers".into(), auth));
                        q_capture.lock().unwrap().push(raw_query);
                        assert_eq!(req.query.as_deref(), Some("studio"));
                        assert_eq!(req.cursor.as_deref(), Some("cur-1"));
                        assert_eq!(req.limit, Some(25));
                        Json(ApiResponse::success(ComputerListResponse {
                            data: vec![sample_node_info("node-1", "Studio", NodeStatus::Enabled)],
                            next_cursor: Some("cur-2".into()),
                            total: 1,
                        }))
                    }
                }
            })
            .post(|Json(req): Json<CreateNodeRequest>| async move {
                let info = sample_node_info("node/special", &req.display_name, NodeStatus::Enabled);
                Json(ApiResponse::success(CreatedNode {
                    node: info,
                    credential: NodeCredential {
                        node_id: "node/special".into(),
                        token: "cred-1".into(),
                        expires_at: req.credential_expires_at,
                    },
                }))
            }),
        )
        .route(
            "/v1/computers/:node_id",
            get({
                let p_capture = Arc::clone(&p_capture);
                move |headers: HeaderMap, Path(node_id): Path<String>| {
                    let p_capture = Arc::clone(&p_capture);
                    async move {
                        let auth = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        p_capture.lock().unwrap().push((node_id.clone(), auth));
                        Json(ApiResponse::success(sample_node_info(
                            &node_id,
                            "Studio",
                            NodeStatus::Enabled,
                        )))
                    }
                }
            })
            .delete(|Path(node_id): Path<String>| async move {
                Json(ApiResponse::success(DeleteComputerResponse { node_id }))
            }),
        )
        .route(
            "/v1/computers/:node_id/name",
            patch(
                |Path(node_id): Path<String>, Json(req): Json<RenameComputerRequest>| async move {
                    Json(ApiResponse::success(sample_node_info(
                        &node_id,
                        &req.display_name,
                        NodeStatus::Enabled,
                    )))
                },
            ),
        )
        .route(
            "/v1/computers/:node_id/status",
            put(
                |Path(node_id): Path<String>, Json(req): Json<SetComputerStatusRequest>| async move {
                    Json(ApiResponse::success(sample_node_info(
                        &node_id,
                        "Studio",
                        req.status,
                    )))
                },
            ),
        )
        .route(
            "/v1/computers/:node_id/credential",
            post(
                |Path(node_id): Path<String>, Json(req): Json<RotateCredentialRequest>| async move {
                    Json(ApiResponse::success(NodeCredential {
                        node_id,
                        token: "rotated-tok".into(),
                        expires_at: req.expires_at,
                    }))
                },
            ),
        );

    let (endpoint, server) = spawn_test_server(router).await;
    let client = ConnectionsClient::from_ca_file(&format!("{endpoint}/"), None).unwrap();
    assert_eq!(client.base_url(), endpoint);

    let list = client
        .list_computers(
            "user-tok",
            &ComputerListRequest {
                query: Some("studio".into()),
                cursor: Some("cur-1".into()),
                limit: Some(25),
            },
        )
        .await
        .unwrap();
    assert_eq!(list.total, 1);
    assert_eq!(list.data[0].mode, NodeMode::Remote);

    let created = client
        .create_computer(
            "user-tok",
            &CreateNodeRequest {
                display_name: "Studio".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: 5000,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.credential.token, "cred-1");

    let got = client
        .get_computer("user-tok", "node/special")
        .await
        .unwrap();
    assert_eq!(got.node_id, "node/special");

    let renamed = client
        .rename_computer(
            "user-tok",
            "node/special",
            &RenameComputerRequest {
                node_id: "node/special".into(),
                display_name: "Renamed".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.display_name, "Renamed");

    let disabled = client
        .set_computer_status(
            "user-tok",
            "node/special",
            &SetComputerStatusRequest {
                node_id: "node/special".into(),
                status: NodeStatus::Disabled,
            },
        )
        .await
        .unwrap();
    assert_eq!(disabled.status, NodeStatus::Disabled);

    let rotated = client
        .rotate_computer_credential(
            "user-tok",
            "node/special",
            &RotateCredentialRequest {
                node_id: "node/special".into(),
                expires_at: 9000,
            },
        )
        .await
        .unwrap();
    assert_eq!(rotated.node_id, "node/special");
    assert_eq!(rotated.token, "rotated-tok");
    assert_eq!(rotated.expires_at, 9000);

    let deleted = client
        .delete_computer("user-tok", "node/special")
        .await
        .unwrap();
    assert_eq!(deleted.node_id, "node/special");

    {
        let paths = recorded_paths.lock().unwrap();
        assert_eq!(paths[0].1.as_deref(), Some("Bearer user-tok"));
        assert_eq!(paths[1].0, "node/special");
        assert_eq!(paths[1].1.as_deref(), Some("Bearer user-tok"));
    }
    assert_eq!(
        recorded_queries.lock().unwrap()[0].as_deref(),
        Some("query=studio&cursor=cur-1&limit=25")
    );

    let err = client.get_computer("  ", "node-1").await.unwrap_err();
    assert!(err.is_code(ErrorCode::Unauthenticated));

    for bad_id in ["", "   ", ".", ".."] {
        let err = client.get_computer("user-tok", bad_id).await.unwrap_err();
        assert!(err.is_code(ErrorCode::InvalidRequest));
    }

    let missing_ca = ConnectionsClient::from_ca_file(
        "https://talos.example",
        Some(std::path::Path::new("/nonexistent/ca.pem")),
    )
    .unwrap_err();
    assert!(missing_ca.is_code(ErrorCode::InvalidRequest));

    server.abort();
}

#[tokio::test]
async fn verify_endpoint_sends_empty_body_with_node_id_and_bearer_headers() {
    let recorded = RecordedRequests::default();
    let seen_body = Arc::new(Mutex::new(None::<bytes::Bytes>));
    let seen_body_capture = Arc::clone(&seen_body);

    let router = Router::new()
        .route(
            PATH_CONNECTION_VERIFY,
            post(
                move |State(state): State<RecordedRequests>,
                      headers: HeaderMap,
                      body: bytes::Bytes| {
                    let seen_body_capture = Arc::clone(&seen_body_capture);
                    async move {
                        state.record(PATH_CONNECTION_VERIFY, &headers);
                        *seen_body_capture.lock().unwrap() = Some(body);
                        Json(ApiResponse::success(ConnectionVerifyResponse {
                            valid: true,
                            node_id: "node-123".into(),
                            owner_user_id: "user-456".into(),
                        }))
                    }
                },
            ),
        )
        .with_state(recorded.clone());

    let (endpoint, server) = spawn_test_server(router).await;
    let client = ConnectionsClient::new(&endpoint, None).unwrap();
    let credential = ConnectionAuth {
        node_id: "node-123".into(),
        token: "cred-secret".into(),
    };

    let verified = client.verify(&credential).await.unwrap();
    assert_eq!(
        verified,
        ConnectionVerifyResponse {
            valid: true,
            node_id: "node-123".into(),
            owner_user_id: "user-456".into(),
        }
    );
    assert!(seen_body.lock().unwrap().as_ref().unwrap().is_empty());

    let requests = recorded.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, PATH_CONNECTION_VERIFY);
    assert_eq!(requests[0].node_id.as_deref(), Some("node-123"));
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer cred-secret")
    );

    server.abort();
}
