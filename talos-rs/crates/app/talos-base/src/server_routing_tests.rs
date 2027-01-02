use super::*;
use axum::body::{to_bytes, Body};
use axum::extract::Path as AxumPath;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::path::Path;
use talos_auth::{AuthService, RequestIdentity, UserRole, UserType};
use talos_config::{Config, ConnectionsRegistration, ProviderModelConfig, TalosPaths};
use talos_types::{ApiResponse, ComputerListResponse, NodeHealth, NodeInfo, NodeMode, NodeStatus};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

struct StaticTokenAuth;

#[async_trait::async_trait]
impl AuthService for StaticTokenAuth {
    fn local_identity(&self, token: &str) -> TalosResult<RequestIdentity> {
        let user_id = match token {
            "alice-token" => "alice",
            "bob-token" => "bob",
            _ => {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Unknown test token.",
                ))
            }
        };
        Ok(RequestIdentity {
            user_id: user_id.to_owned(),
            username: Some(user_id.to_owned()),
            role: UserRole::User,
            user_type: UserType::Free,
            auth_disabled: false,
            access_token: Some(token.to_owned()),
        })
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        self.local_identity(token)
    }

    async fn logout(&self, _: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }
}

fn test_server_config(dir: &Path, base_url: String, auth: bool) -> Config {
    let paths = TalosPaths::from_home(dir.to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.gateway.auth = auth;
    config.agent.kernel.workspace_dir = dir.join("workspace").to_string_lossy().into_owned();
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.api_key = None;
    config.llm.anthropic.models = vec![ProviderModelConfig {
        name: config.llm.model.clone(),
        context_window: 32_768,
        ..ProviderModelConfig::new(config.llm.model.clone())
    }];
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    config.connections.base_url = base_url;
    crate::tests::persist_fixture_config(&config);
    config
}

async fn build_server_runtime(config: Config) -> crate::TalosApplicationRuntime {
    let migrations =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    crate::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&migrations),
        Default::default(),
        crate::LocalProduct::Server,
        crate::ComputerRegistration::Enabled,
    )
    .await
    .unwrap()
}

fn test_http_router(runtime: &crate::TalosApplicationRuntime) -> Router {
    let mut server = talos_gateway_http::HttpServer::new(
        runtime.gateway.clone(),
        Arc::new(StaticTokenAuth),
        runtime.config.clone(),
        "127.0.0.1",
        0,
    )
    .with_auth_disabled(false);
    server = ServerComputerRouter::assemble(server, runtime.host.clone(), CancellationToken::new());
    server.router()
}

fn remote_node(node_id: &str, owner: &str, name: &str) -> NodeInfo {
    NodeInfo {
        node_id: node_id.to_owned(),
        display_name: name.to_owned(),
        mode: NodeMode::Remote,
        status: NodeStatus::Enabled,
        health: NodeHealth::Healthy,
        lease_expires_at: None,
        last_heartbeat_at: None,
        created_at: 1,
        updated_at: 1,
        owner_user_id: Some(owner.to_owned()),
        available: true,
        credential_expires_at: None,
        system_info: None,
    }
}

#[tokio::test]
async fn authenticated_server_exposes_local_computer_without_connections_lease() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_server_config(dir.path(), "http://127.0.0.1:9".into(), true);
    let runtime = build_server_runtime(config).await;
    let router = test_http_router(&runtime);

    let list_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/computers")
                .header("authorization", "Bearer alice-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = to_bytes(list_resp.into_body(), 64 * 1024).await.unwrap();
    let ApiResponse::Success { data: page } =
        serde_json::from_slice::<ApiResponse<ComputerListResponse>>(&list_body).unwrap()
    else {
        panic!("expected computer list success");
    };
    assert_eq!(page.data.len(), 1);
    assert_eq!(page.data[0].node_id, talos_types::LOCAL_COMPUTER_ID);

    let read_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/computers/local")
                .header("authorization", "Bearer alice-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read_resp.status(), StatusCode::OK);

    let local_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/computers/local")
                .header("authorization", "Bearer alice-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(local_resp.status(), StatusCode::OK);
    let local_body = to_bytes(local_resp.into_body(), 64 * 1024).await.unwrap();
    let local_json: Value = serde_json::from_slice(&local_body).unwrap();
    assert_eq!(local_json["data"]["nodeId"], talos_types::LOCAL_COMPUTER_ID);

    let direct_resp = router
        .oneshot(
            Request::builder()
                .uri("/v1/workspace/info")
                .header("authorization", "Bearer alice-token")
                .header("x-talos-computer", talos_types::LOCAL_COMPUTER_ID)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(direct_resp.status(), StatusCode::OK);

    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
}

#[tokio::test]
async fn server_routes_own_cloud_uuid_locally_and_proxies_remote_http_and_sse() {
    let local_id = "11111111-1111-4111-8111-111111111111";
    let remote_id = "22222222-2222-4222-8222-222222222222";
    let foreign_id = "33333333-3333-4333-8333-333333333333";

    let mock_connections = Router::new()
        .route(
            "/v1/capabilities",
            get(|| async {
                let routes = talos_types::computer_routes::DeploymentRouteConfig {
                    public_forwarder: talos_types::computer_routes::PublicForwarderKind::Native,
                    relay_advertised: true,
                    lan_direct_enabled: true,
                    native_control_enabled: false,
                }
                .to_capabilities()
                .unwrap();
                Json(ApiResponse::success(
                    talos_app_protocol::requests::ServerCapabilities {
                        relay: true,
                        computer_routes: Some(routes),
                        ..Default::default()
                    },
                ))
            }),
        )
        .route(
            "/v1/computers/:node_id",
            get(
                move |headers: HeaderMap, AxumPath(node_id): AxumPath<String>| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok());
                    if auth == Some("Bearer alice-token") && node_id == remote_id {
                        return (
                            StatusCode::OK,
                            Json(ApiResponse::success(remote_node(
                                remote_id, "alice", "Remote B",
                            ))),
                        )
                            .into_response();
                    }
                    (
                        StatusCode::NOT_FOUND,
                        Json(ApiResponse::<NodeInfo>::error(
                            TalosError::new(ErrorCode::ResourceNotFound, "Computer not found.")
                                .to_api_error(),
                        )),
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/v1/workspace/info",
            get(move |headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok()),
                    Some("Bearer alice-token")
                );
                assert_eq!(
                    headers
                        .get("x-talos-computer")
                        .and_then(|v| v.to_str().ok()),
                    Some(remote_id)
                );
                (
                    StatusCode::OK,
                    Json(ApiResponse::success(json!({ "proxied": remote_id }))),
                )
            }),
        )
        .route(
            "/v1/timeline/subscribe",
            post(move |headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok()),
                    Some("Bearer alice-token")
                );
                assert_eq!(
                    headers
                        .get("x-talos-computer")
                        .and_then(|v| v.to_str().ok()),
                    Some(remote_id)
                );
                let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(
                    axum::body::Bytes::from_static(b"event: message\ndata: {\"ok\":true}\n\n"),
                )]);
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let conn_server = tokio::spawn(async move {
        axum::serve(listener, mock_connections).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let mut config = test_server_config(dir.path(), base_url.clone(), true);
    let cred_file = config.talos_paths().conf_dir.join("computer.credential");
    std::fs::write(&cred_file, "secret-cred").unwrap();
    config.connections.registration = Some(ConnectionsRegistration {
        node_id: local_id.to_owned(),
        issuer: base_url,
        credential_file: cred_file,
    });
    crate::tests::persist_fixture_config(&config);

    let runtime = build_server_runtime(config).await;
    runtime
        .host
        .stores
        .nodes
        .confirm_remote_computer(&remote_node(local_id, "alice", "Server A"))
        .await
        .unwrap();
    let router = test_http_router(&runtime);

    // 1. Local Cloud UUID routes directly to local execution for owner alice.
    let local_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/workspace/info")
                .header("authorization", "Bearer alice-token")
                .header("x-talos-computer", local_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(local_resp.status(), StatusCode::OK);
    let local_json: Value =
        serde_json::from_slice(&to_bytes(local_resp.into_body(), 64 * 1024).await.unwrap())
            .unwrap();
    assert!(local_json["data"]["userWorkspaceDir"].is_string());

    // 2. Non-owner bob gets 404 ResourceNotFound for Server A's UUID.
    let foreign_local = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/workspace/info")
                .header("authorization", "Bearer bob-token")
                .header("x-talos-computer", local_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_local.status(), StatusCode::NOT_FOUND);

    // 3. Another owned Computer B proxies HTTP to talos-connections.
    let remote_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/workspace/info")
                .header("authorization", "Bearer alice-token")
                .header("x-talos-computer", remote_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(remote_resp.status(), StatusCode::OK);
    let remote_json: Value =
        serde_json::from_slice(&to_bytes(remote_resp.into_body(), 64 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(remote_json["data"]["proxied"], remote_id);

    // 4. SSE streaming proxies end-to-end with text/event-stream preserved.
    let sse_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/timeline/subscribe")
                .header("authorization", "Bearer alice-token")
                .header("x-talos-computer", remote_id)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_eq!(
        sse_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    let sse_body = to_bytes(sse_resp.into_body(), 64 * 1024).await.unwrap();
    assert_eq!(
        std::str::from_utf8(&sse_body).unwrap(),
        "event: message\ndata: {\"ok\":true}\n\n"
    );

    // 5. Unknown/unowned Computer returns 404 ResourceNotFound.
    let unknown_resp = router
        .oneshot(
            Request::builder()
                .uri("/v1/workspace/info")
                .header("authorization", "Bearer alice-token")
                .header("x-talos-computer", foreign_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unknown_resp.status(), StatusCode::NOT_FOUND);

    conn_server.abort();
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
}

#[tokio::test]
async fn unavailable_connections_returns_503_for_remote_computer_target() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_server_config(dir.path(), "file:///unavailable-connections".into(), true);
    let runtime = build_server_runtime(config).await;
    let router = test_http_router(&runtime);

    let resp = router
        .oneshot(
            Request::builder()
                .uri("/v1/workspace/info")
                .header("authorization", "Bearer alice-token")
                .header("x-talos-computer", "22222222-2222-4222-8222-222222222222")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
}
