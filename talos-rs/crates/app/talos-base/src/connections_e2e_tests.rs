use std::{sync::Arc, time::Duration};

use axum::{
    extract::Extension,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use reqwest_websocket::{Message as WsMessage, RequestBuilderExt, WebSocket};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use talos_app_protocol::relay::RelayRequestIdentity;
use talos_auth::{Actor, AuthService, RequestIdentity, UserRole, UserType};
use talos_connections::{run_migrations, ConnectionsConfig, ConnectionsServer, ConnectionsStore};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_gateway_http::SelectedComputer;
use talos_storage::SqliteStorage;
use talos_types::{
    ApiResponse, BrowserInputMode, ConnectionAuth, ConnectionRegisterRequest, CreateNodeRequest,
    DesktopOpenRequest, DesktopViewGrant, NodeHealth, NodeOperatingSystem, NodeSystemInfo,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::{
    connections_client::ConnectionsClient,
    connections_session::{ConnectionLeaseUpdate, RelayTlsTrust},
    relay_host::{spawn_with_media, RelayMediaHandler},
};

const EXPECTED_STREAM_ID: &str = "ds-e2e-1";
const EXPECTED_TICKET: &str = "dt-e2e-secret";

struct TestAuthService;

#[async_trait::async_trait]
impl AuthService for TestAuthService {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    fn local_identity(&self, token: &str) -> TalosResult<RequestIdentity> {
        let user_id = match token {
            "alice-token" => "alice",
            "bob-token" => "bob",
            _ => {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Unknown token.",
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
}

fn sample_system_info() -> NodeSystemInfo {
    NodeSystemInfo {
        os: NodeOperatingSystem::Linux,
        os_version: Some("6.8".into()),
        architecture: "x86_64".into(),
        hostname: Some("alice-studio".into()),
        cpu_model: Some("Test CPU".into()),
        logical_cpu_count: 8,
        memory_bytes: 16 * 1024 * 1024 * 1024,
        board_model: None,
        network_interfaces: vec![],
        graphics: vec![],
        worker_version: "0.1.0-test".into(),
    }
}

fn decode_success<T: DeserializeOwned>(bytes: &[u8]) -> T {
    match serde_json::from_slice::<ApiResponse<T>>(bytes).unwrap() {
        ApiResponse::Success { data } => data,
        ApiResponse::Error { error } => panic!("unexpected API error: {:?}", error),
    }
}

async fn send_http<B: Serialize>(
    client: &reqwest::Client,
    base_url: &str,
    method: Method,
    path: &str,
    token: &str,
    computer_id: &str,
    body: Option<&B>,
) -> (StatusCode, Vec<u8>) {
    let mut req = client
        .request(method, format!("{base_url}{path}"))
        .bearer_auth(token)
        .header("x-talos-computer", computer_id);
    if let Some(payload) = body {
        req = req.json(payload);
    }
    let resp = req.send().await.unwrap();
    (resp.status(), resp.bytes().await.unwrap().to_vec())
}

async fn open_desktop_ws(
    ws_client: &reqwest::Client,
    addr: std::net::SocketAddr,
    stream_id: &str,
    ticket: &str,
    token: &str,
) -> WebSocket {
    let mut socket = ws_client
        .get(format!(
            "ws://{addr}/v1/desktop/stream?streamId={stream_id}"
        ))
        .version(reqwest::Version::HTTP_11)
        .header(reqwest::header::ORIGIN, format!("http://{addr}"))
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap();
    let auth = json!({ "ticket": ticket, "accessToken": token }).to_string();
    socket.send(WsMessage::Text(auth)).await.unwrap();
    socket
}

async fn ping_handler(
    Extension(selected): Extension<SelectedComputer>,
    Extension(identity): Extension<RelayRequestIdentity>,
) -> impl IntoResponse {
    Json(ApiResponse::success(json!({
        "computer": selected.requested_alias,
        "userId": identity.0.user_id,
    })))
}

async fn desktop_open_handler(Json(req): Json<DesktopOpenRequest>) -> impl IntoResponse {
    let grant = DesktopViewGrant {
        ticket: EXPECTED_TICKET.into(),
        stream_id: EXPECTED_STREAM_ID.into(),
        viewer_id: req.viewer_id,
        generation: req.generation,
        input_mode: req.input_mode,
        controller_id: req.controller_id,
        input_epoch: req.input_epoch,
        expires_at: chrono::Utc::now().timestamp() + 30,
    };
    (
        [("x-talos-product-operation", "desktop-open")],
        Json(ApiResponse::success(grant)),
    )
}

#[tokio::test]
async fn connections_server_client_and_relay_host_work_end_to_end() {
    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_migrations(storage.pool()).await.unwrap();
    let server = ConnectionsServer::new(
        ConnectionsStore::new(storage.pool().clone()),
        Arc::new(TestAuthService),
        ConnectionsConfig::default(),
    );

    let shutdown = CancellationToken::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let router = server.router(shutdown.clone());
    let ending = shutdown.clone();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(ending.cancelled_owned())
            .await
            .unwrap();
    });

    let alice = Actor::regular("alice");
    let created = server
        .directory()
        .create_computer(
            &alice,
            CreateNodeRequest {
                display_name: "Alice Studio".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let node_id = created.node.node_id.clone();

    let conn_client = ConnectionsClient::new(&base_url, None).unwrap();
    let cred = ConnectionAuth {
        node_id: node_id.clone(),
        token: created.credential.token,
    };
    let registered = conn_client
        .register(
            &cred,
            ConnectionRegisterRequest {
                system_info: Some(sample_system_info()),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (
            registered.node_id.as_str(),
            registered.owner_user_id.as_str()
        ),
        (node_id.as_str(), "alice")
    );

    let initial_lease = ConnectionAuth {
        node_id: node_id.clone(),
        token: registered.lease_token,
    };
    let renewed = conn_client.renew_lease(&initial_lease).await.unwrap();
    let lease_auth = ConnectionAuth {
        node_id: node_id.clone(),
        token: renewed.lease_token,
    };
    let hb = conn_client
        .heartbeat(&lease_auth, NodeHealth::Healthy)
        .await
        .unwrap();
    assert!(hb.lease_expires_at >= renewed.lease_expires_at);
    assert!(!server.directory().is_online(&node_id).await);

    let (lease_tx, leases) = tokio::sync::watch::channel(Some(ConnectionLeaseUpdate {
        auth: lease_auth.clone(),
        owner_user_id: renewed.owner_user_id,
        lease_expires_at: renewed.lease_expires_at,
    }));

    let host_router = Router::new()
        .route("/v1/ping", get(ping_handler))
        .route("/v1/desktop/open", post(desktop_open_handler));
    let media_handler: RelayMediaHandler = Arc::new(|open, mut channel| {
        Box::pin(async move {
            if open.ticket != EXPECTED_TICKET
                || open.media_stream_id != EXPECTED_STREAM_ID
                || open.identity.0.user_id != "alice"
            {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Desktop media mismatch.",
                ));
            }
            channel.accept();
            while let Some(chunk) = channel.rx.recv().await {
                let mut reply = b"host:".to_vec();
                reply.extend_from_slice(&chunk?);
                if channel.tx.send(reply).await.is_err() {
                    break;
                }
            }
            Ok(())
        })
    });
    let relay_stop = CancellationToken::new();
    let host = spawn_with_media(
        base_url.clone(),
        RelayTlsTrust::default(),
        leases,
        host_router,
        Some(media_handler),
        relay_stop.clone(),
    );

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let ws_client = reqwest::Client::builder()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let (status, ping_bytes) = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let resp = send_http::<()>(
                &http,
                &base_url,
                Method::GET,
                "/v1/ping",
                "alice-token",
                &node_id,
                None,
            )
            .await;
            if resp.0 != StatusCode::SERVICE_UNAVAILABLE {
                break resp;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert!(server.directory().is_online(&node_id).await);
    assert_eq!(status, StatusCode::OK);
    let ping_data: Value = decode_success(&ping_bytes);
    assert_eq!(ping_data["computer"], node_id);
    assert_eq!(ping_data["userId"], "alice");

    let (bob_status, _) = send_http::<()>(
        &http,
        &base_url,
        Method::GET,
        "/v1/ping",
        "bob-token",
        &node_id,
        None,
    )
    .await;
    assert_eq!(bob_status, StatusCode::FORBIDDEN);

    let open_req = DesktopOpenRequest {
        node_id: node_id.clone(),
        target_id: "target-1".into(),
        viewer_id: "viewer-1".into(),
        generation: "gen-1".into(),
        input_mode: BrowserInputMode::Control,
        controller_id: Some("viewer-1".into()),
        input_epoch: Some(1),
    };
    let (open_status, open_bytes) = send_http(
        &http,
        &base_url,
        Method::POST,
        "/v1/desktop/open",
        "alice-token",
        &node_id,
        Some(&open_req),
    )
    .await;
    assert_eq!(open_status, StatusCode::OK);
    let grant: DesktopViewGrant = decode_success(&open_bytes);
    assert_eq!(
        (grant.stream_id.as_str(), grant.ticket.as_str()),
        (EXPECTED_STREAM_ID, EXPECTED_TICKET)
    );

    let mut ws1 = open_desktop_ws(
        &ws_client,
        addr,
        &grant.stream_id,
        &grant.ticket,
        "alice-token",
    )
    .await;
    ws1.send(WsMessage::Binary(b"click-1".to_vec().into()))
        .await
        .unwrap();
    let echoed = loop {
        match tokio::time::timeout(Duration::from_secs(5), ws1.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
        {
            WsMessage::Binary(bytes) => break bytes.to_vec(),
            WsMessage::Ping(p) => ws1.send(WsMessage::Pong(p)).await.unwrap(),
            WsMessage::Pong(_) => continue,
            other => panic!("unexpected desktop WS frame: {other:?}"),
        }
    };
    assert_eq!(echoed, b"host:click-1");

    let mut ws2 = open_desktop_ws(
        &ws_client,
        addr,
        &grant.stream_id,
        &grant.ticket,
        "alice-token",
    )
    .await;
    let second_outcome = tokio::time::timeout(Duration::from_secs(3), ws2.next())
        .await
        .unwrap();
    assert!(matches!(
        second_outcome,
        None | Some(Ok(WsMessage::Close { .. })) | Some(Err(_))
    ));

    assert!(
        conn_client
            .unregister(&lease_auth)
            .await
            .unwrap()
            .unregistered
    );

    let mut after_unregister = StatusCode::OK;
    for _ in 0..40 {
        after_unregister = send_http::<()>(
            &http,
            &base_url,
            Method::GET,
            "/v1/ping",
            "alice-token",
            &node_id,
            None,
        )
        .await
        .0;
        if after_unregister == StatusCode::SERVICE_UNAVAILABLE {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(after_unregister, StatusCode::SERVICE_UNAVAILABLE);

    relay_stop.cancel();
    let _ = lease_tx.send(None);
    host.abort();
    let _ = host.await;
    shutdown.cancel();
    server_task.await.unwrap();
}

#[cfg(feature = "server")]
#[tokio::test]
async fn server_product_outbound_relay_serves_models_and_sessions_end_to_end() {
    use talos_config::{
        AgentNodeRunnerConfig, AgentNodeTransport, Config, ProviderModelConfig, TalosPaths,
    };

    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_migrations(storage.pool()).await.unwrap();
    let server = ConnectionsServer::new(
        ConnectionsStore::new(storage.pool().clone()),
        Arc::new(TestAuthService),
        ConnectionsConfig::default(),
    );

    let shutdown = CancellationToken::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let router = server.router(shutdown.clone());
    let ending = shutdown.clone();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(ending.cancelled_owned())
            .await
            .unwrap();
    });

    let alice = Actor::regular("alice");
    let created = server
        .directory()
        .create_computer(
            &alice,
            CreateNodeRequest {
                display_name: "Alice Talos Server".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let node_id = created.node.node_id.clone();

    let home = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(home.path().to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let credential_file = paths.conf_dir.join("worker.credential");
    talos_fs::write_bytes_with(
        &credential_file,
        created.credential.token.as_bytes(),
        talos_fs::WriteOptions::default().with_permissions(talos_fs::FilePermissions::unix(0o600)),
    )
    .unwrap();

    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.agent.kernel.workspace_dir =
        home.path().join("workspace").to_string_lossy().into_owned();
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.api_key = None;
    config.llm.anthropic.models = vec![ProviderModelConfig {
        name: config.llm.model.clone(),
        context_window: 32_768,
        ..ProviderModelConfig::new(config.llm.model.clone())
    }];
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    config.cloud.agent_base_url = base_url.clone();
    config.agent_node.runner = Some(AgentNodeRunnerConfig {
        transport: Some(AgentNodeTransport::Outbound),
        node_id: node_id.clone(),
        control_plane_endpoint: base_url.clone(),
        credential_file,
        trusted_ca_file: None,
    });
    crate::tests::persist_fixture_config(&config);

    let migration_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    let runtime = crate::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&migration_dir),
        crate::SessionOwnershipPolicy::default(),
        crate::LocalProduct::Server,
        crate::ComputerRegistration::Enabled,
    )
    .await
    .unwrap();

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let (status, models_bytes) = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let resp = send_http::<()>(
                &http,
                &base_url,
                Method::GET,
                "/v1/models",
                "alice-token",
                &node_id,
                None,
            )
            .await;
            if resp.0 != StatusCode::SERVICE_UNAVAILABLE {
                break resp;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "unexpected status {status}: {}",
        String::from_utf8_lossy(&models_bytes)
    );
    let models: talos_types::ModelListResponse = decode_success(&models_bytes);
    assert!(!models.models.is_empty());
    assert!(server.directory().is_online(&node_id).await);

    let (sessions_status, sessions_bytes) = send_http::<()>(
        &http,
        &base_url,
        Method::GET,
        "/v1/sessions",
        "alice-token",
        &node_id,
        None,
    )
    .await;
    assert_eq!(sessions_status, StatusCode::OK);
    let sessions: talos_types::SessionListResponse = decode_success(&sessions_bytes);
    assert!(sessions.sessions.is_empty());

    let (caps_status, caps_bytes) = send_http::<()>(
        &http,
        &base_url,
        Method::GET,
        "/v1/capabilities",
        "alice-token",
        &node_id,
        None,
    )
    .await;
    assert_eq!(caps_status, StatusCode::OK);
    let caps: talos_app_protocol::requests::ServerCapabilities = decode_success(&caps_bytes);
    assert!(caps.relay);

    let (bob_status, _) = send_http::<()>(
        &http,
        &base_url,
        Method::GET,
        "/v1/models",
        "bob-token",
        &node_id,
        None,
    )
    .await;
    assert_eq!(bob_status, StatusCode::FORBIDDEN);

    if let Some(registration) = runtime.worker_registration.lock().await.take() {
        registration.shutdown().await.unwrap();
    }
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
    shutdown.cancel();
    server_task.await.unwrap();
}
