#[path = "connections_edge_tests.rs"]
mod edge_tests;

use super::*;
use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode},
    Connection, SqliteConnection,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use talos_app_protocol::relay::{
    HostToRelay, RelayHeader, RelayResponseHead, RelayToHost, RELAY_VERSION,
};
use talos_app_protocol::requests::ServerCapabilities;
use talos_auth::{
    AuthService, CloudAuthService, CloudLoginCancelRequest, CloudLoginClientKind,
    CloudLoginService, CloudLoginStartRequest, CloudLoginStartResponse, CloudLoginStatusResponse,
    CloudSessionCache, CloudSessionCacheManager, RequestIdentity, UserRole, UserType,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::SqliteStorage;
use talos_types::{
    ApiResponse, AuthLogoutResponse, BrowserInputMode, CloudLoginCancelResponse, ConnectionAuth,
    ConnectionHeartbeatRequest, ConnectionHeartbeatResponse, ConnectionLeaseResponse,
    ConnectionRegisterRequest, ConnectionUnregisterResponse, CreatedNode, DeleteComputerResponse,
    DesktopOpenRequest, DesktopViewGrant, FilePreviewDescriptor, FilePreviewMetadata,
    FilePreviewPrepareRequest, FilePreviewSource, McpAuthenticationStartRequest,
    McpAuthenticationStartResponse, McpDefinitionRef, McpOAuthConfig, NodeHealth, NodeInfo,
    NodeOperatingSystem, NodeStatus, NodeSystemInfo, PluginInstallId, RenameComputerRequest,
    RotateCredentialRequest, SetComputerStatusRequest, UserCurrentResponse,
    HEADER_CONNECTION_NODE_ID, PATH_CONNECTION_HEARTBEAT, PATH_CONNECTION_REGISTER,
    PATH_CONNECTION_RENEW_LEASE, PATH_CONNECTION_UNREGISTER,
};
use tokio::net::TcpListener;
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message},
    MaybeTlsStream, WebSocketStream,
};
use tokio_util::sync::CancellationToken;

type WsSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct TestAuthService;

#[async_trait::async_trait]
impl AuthService for TestAuthService {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }
    fn local_identity(&self, token: &str) -> TalosResult<RequestIdentity> {
        let (user_id, role) = match token {
            "alice-token" => ("alice", UserRole::User),
            "bob-token" => ("bob", UserRole::User),
            "admin-token" => ("admin", UserRole::Admin),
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
            role,
            user_type: UserType::Free,
            auth_disabled: false,
            access_token: Some(token.to_owned()),
        })
    }
    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        self.local_identity(token)
    }
}

struct TestHarness {
    addr: std::net::SocketAddr,
    base_url: String,
    client: reqwest::Client,
    shutdown: CancellationToken,
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

struct MockHostHandle {
    disconnect: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    preview_id: String,
    oauth_callbacks: Arc<AtomicUsize>,
}

impl TestHarness {
    async fn start(config: ConnectionsConfig) -> Self {
        Self::start_with(config, Arc::new(TestAuthService), None, None).await
    }

    async fn start_with(
        config: ConnectionsConfig,
        auth: Arc<dyn AuthService>,
        cloud_login: Option<Arc<CloudLoginService>>,
        webui_dir: Option<PathBuf>,
    ) -> Self {
        let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap();
        run_migrations(storage.pool()).await.unwrap();
        let store = ConnectionsStore::new(storage.pool().clone());
        let mut server = ConnectionsServer::new(store, auth, config).with_webui_dir(webui_dir);
        if let Some(login) = cloud_login {
            server = server.with_cloud_login(login);
        }
        let _ = server.directory();
        let shutdown = CancellationToken::new();
        let router = server.router(shutdown.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ending = shutdown.clone();
        tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(ending.cancelled_owned())
                .await
                .unwrap();
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        Self {
            addr,
            base_url: format!("http://{addr}"),
            client,
            shutdown,
        }
    }

    async fn call<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        computer: Option<&str>,
        body: Option<&B>,
    ) -> (StatusCode, Vec<u8>) {
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.base_url));
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        if let Some(c) = computer {
            req = req.header("x-talos-computer", c);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.unwrap();
        (resp.status(), resp.bytes().await.unwrap().to_vec())
    }

    async fn conn_post<B: Serialize>(
        &self,
        path: &str,
        node_id: &str,
        token: &str,
        body: Option<&B>,
    ) -> (StatusCode, Vec<u8>) {
        let mut req = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header(HEADER_CONNECTION_NODE_ID, node_id)
            .bearer_auth(token);
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.unwrap();
        (resp.status(), resp.bytes().await.unwrap().to_vec())
    }

    async fn create_computer(&self, token: &str, name: &str) -> CreatedNode {
        let body = json!({ "displayName": name, "credentialExpiresAt": chrono::Utc::now().timestamp() + 3600 });
        let (status, bytes) = self
            .call(
                Method::POST,
                "/v1/computers",
                Some(token),
                None,
                Some(&body),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        decode_success(&bytes)
    }

    async fn register_computer(
        &self,
        node_id: &str,
        cred: &str,
        system_info: Option<NodeSystemInfo>,
    ) -> ConnectionLeaseResponse {
        let (status, bytes) = self
            .conn_post(
                PATH_CONNECTION_REGISTER,
                node_id,
                cred,
                Some(&ConnectionRegisterRequest { system_info }),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        decode_success(&bytes)
    }

    async fn open_desktop_ws(&self, stream_id: &str, ticket: &str, token: &str) -> WsSocket {
        let mut req = format!("ws://{}/v1/desktop/stream?streamId={stream_id}", self.addr)
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("origin", format!("http://{}", self.addr).parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        ws.send(Message::Text(
            json!({ "ticket": ticket, "accessToken": token })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        ws
    }

    async fn connect_host(&self, label: &'static str, auth: ConnectionAuth) -> MockHostHandle {
        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("ws://{}/talos/product/connect", self.addr))
                .await
                .unwrap();
        send_host_frame(
            &mut socket,
            HostToRelay::Hello {
                version: RELAY_VERSION,
                host_id: format!("host-{label}"),
                auth,
            },
        )
        .await;
        assert!(matches!(
            next_relay_frame(&mut socket).await,
            Some(RelayToHost::Ready {
                version: RELAY_VERSION
            })
        ));

        let disconnect = CancellationToken::new();
        let stop = disconnect.clone();
        let preview_id = uuid::Uuid::new_v4().to_string();
        let preview_id_for_task = preview_id.clone();
        let oauth_callbacks = Arc::new(AtomicUsize::new(0));
        let oauth_counter = oauth_callbacks.clone();

        let task = tokio::spawn(async move {
            let mut pending_http = HashMap::new();
            let mut media_seq: HashMap<u64, u64> = HashMap::new();
            loop {
                tokio::select! {
                    _ = stop.cancelled() => { let _ = socket.send(Message::Close(None)).await; break; }
                    msg = socket.next() => {
                        let Some(Ok(frame)) = msg else { break; };
                        let raw = match frame {
                            Message::Text(t) => t.as_bytes().to_vec(),
                            Message::Binary(b) => b.to_vec(),
                            Message::Ping(p) => { let _ = socket.send(Message::Pong(p)).await; continue; }
                            Message::Pong(_) => continue,
                            Message::Close(_) | Message::Frame(_) => break,
                        };
                        let Ok(relay_msg) = serde_json::from_slice::<RelayToHost>(&raw) else { continue; };
                        match relay_msg {
                            RelayToHost::Request { head } => { pending_http.insert(head.stream_id, head); }
                            RelayToHost::Data { stream_id, sequence, data } => {
                                send_host_frame(&mut socket, HostToRelay::Window { stream_id, acknowledged: sequence }).await;
                                if let Some(seq) = media_seq.get_mut(&stream_id) {
                                    *seq += 1;
                                    send_host_frame(&mut socket, HostToRelay::Data { stream_id, sequence: *seq, data }).await;
                                }
                            }
                            RelayToHost::End { stream_id } => {
                                if let Some(head) = pending_http.remove(&stream_id) {
                                    handle_mock_http(&mut socket, label, &preview_id_for_task, &oauth_counter, head).await;
                                } else { media_seq.remove(&stream_id); }
                            }
                            RelayToHost::MediaOpen { open } => {
                                assert_eq!((open.ticket.as_str(), open.media_stream_id.as_str()), ("dt-secret-1", "ds-1"));
                                assert_eq!(open.identity.0.user_id, "alice");
                                assert!(open.identity.0.access_token.is_none());
                                media_seq.insert(open.stream_id, 0);
                                send_host_frame(&mut socket, HostToRelay::MediaReady { stream_id: open.stream_id }).await;
                            }
                            RelayToHost::Cancel { stream_id } => { pending_http.remove(&stream_id); media_seq.remove(&stream_id); }
                            RelayToHost::Window { .. } | RelayToHost::Failure { .. } | RelayToHost::Ready { .. } => {}
                        }
                    }
                }
            }
        });
        MockHostHandle {
            disconnect,
            task,
            preview_id,
            oauth_callbacks,
        }
    }
}

async fn handle_mock_http(
    socket: &mut WsSocket,
    label: &str,
    preview_id: &str,
    oauth_counter: &AtomicUsize,
    head: talos_app_protocol::relay::RelayRequestHead,
) {
    let stream_id = head.stream_id;
    let json_ct = || RelayHeader {
        name: "content-type".into(),
        value: "application/json".into(),
    };
    let text_ct = || RelayHeader {
        name: "content-type".into(),
        value: "text/plain".into(),
    };
    let op = |v: &str| RelayHeader {
        name: "x-talos-product-operation".into(),
        value: v.into(),
    };
    let (status, headers, body) = match head.path_and_query.as_str() {
        "/v1/workspace/info" => {
            assert!(
                head.identity.0.user_id == "alice"
                    && head.identity.0.access_token.is_none()
                    && !head.identity.0.auth_disabled
            );
            (
                200,
                vec![json_ct()],
                serde_json::to_vec(&ApiResponse::success(json!({ "computer": label }))).unwrap(),
            )
        }
        "/v1/file-previews" => {
            let desc = FilePreviewDescriptor {
                preview_id: preview_id.to_owned(),
                entry_path: "index.html".into(),
                resource_base_url: None,
                metadata: FilePreviewMetadata {
                    name: "index.html".into(),
                    mime_type: "text/html".into(),
                    size_bytes: 16,
                },
                document: None,
                expires_at: chrono::Utc::now().timestamp() + 300,
            };
            (
                200,
                vec![json_ct(), op("file-preview-prepare")],
                serde_json::to_vec(&ApiResponse::success(desc)).unwrap(),
            )
        }
        p if p.starts_with("/v1/file-previews/resources/") => (
            200,
            vec![text_ct()],
            format!("preview-bytes-{label}").into_bytes(),
        ),
        "/v1/mcp/servers/auth/start" => {
            assert_eq!(
                head.callback_origin.as_deref(),
                Some("https://cloud.example.test")
            );
            let state = if matches!(label, "alice" | "bob") {
                format!("oauth-state-{label}")
            } else {
                "oauth-state-1".to_owned()
            };
            let started = McpAuthenticationStartResponse {
                server: McpDefinitionRef::Plugin {
                    install_id: PluginInstallId("test-plugin".into()),
                },
                attempt_id: format!("attempt-{label}"),
                authorization_url: format!("https://idp.test/auth?state={state}"),
                expires_at: chrono::Utc::now().timestamp() + 300,
            };
            (
                200,
                vec![json_ct(), op("mcp-authentication-start")],
                serde_json::to_vec(&ApiResponse::success(started)).unwrap(),
            )
        }
        p if p.starts_with("/v1/mcp/oauth/callback") => {
            oauth_counter.fetch_add(1, Ordering::SeqCst);
            (
                200,
                vec![text_ct()],
                format!("oauth-ok-{label}").into_bytes(),
            )
        }
        "/v1/desktop/open" => {
            let grant = DesktopViewGrant {
                ticket: "dt-secret-1".into(),
                stream_id: "ds-1".into(),
                viewer_id: "viewer-1".into(),
                generation: "gen-1".into(),
                input_mode: BrowserInputMode::Control,
                controller_id: Some("viewer-1".into()),
                input_epoch: Some(1),
                expires_at: chrono::Utc::now().timestamp() + 30,
            };
            (
                200,
                vec![json_ct(), op("desktop-open")],
                serde_json::to_vec(&ApiResponse::success(grant)).unwrap(),
            )
        }
        _ => (404, vec![text_ct()], b"not found".to_vec()),
    };
    send_host_frame(
        socket,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id,
                status,
                headers,
            },
        },
    )
    .await;
    if !body.is_empty() {
        send_host_frame(
            socket,
            HostToRelay::Data {
                stream_id,
                sequence: 1,
                data: body,
            },
        )
        .await;
    }
    send_host_frame(socket, HostToRelay::End { stream_id }).await;
}

async fn send_host_frame(socket: &mut WsSocket, message: HostToRelay) {
    message.validate().unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&message).unwrap().into(),
        ))
        .await
        .unwrap();
}

async fn next_relay_frame(socket: &mut WsSocket) -> Option<RelayToHost> {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .ok()??
            .ok()?;
        match frame {
            Message::Text(raw) => return serde_json::from_slice(raw.as_bytes()).ok(),
            Message::Binary(raw) => return serde_json::from_slice(&raw).ok(),
            Message::Ping(p) => {
                let _ = socket.send(Message::Pong(p)).await;
            }
            Message::Pong(_) => continue,
            Message::Close(_) | Message::Frame(_) => return None,
        }
    }
}

fn decode_success<T: DeserializeOwned>(bytes: &[u8]) -> T {
    match serde_json::from_slice::<ApiResponse<T>>(bytes).unwrap() {
        ApiResponse::Success { data } => data,
        ApiResponse::Error { error } => panic!("unexpected ApiResponse error: {:?}", error.code),
    }
}

fn sample_system_info() -> NodeSystemInfo {
    NodeSystemInfo {
        os: NodeOperatingSystem::MacOs,
        os_version: Some("15.0".into()),
        architecture: "aarch64".into(),
        hostname: Some("macbook-local".into()),
        cpu_model: Some("Apple M3".into()),
        logical_cpu_count: 8,
        memory_bytes: 16 * 1024 * 1024 * 1024,
        board_model: None,
        network_interfaces: vec![],
        graphics: vec![],
        worker_version: "0.1.0".into(),
    }
}

#[tokio::test]
async fn connections_database_has_zero_business_tables_and_rejects_legacy_db() {
    let fresh = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    run_migrations(fresh.pool()).await.unwrap();
    run_migrations(fresh.pool()).await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name <> '_sqlx_migrations' ORDER BY name",
    ).fetch_all(fresh.pool()).await.unwrap();
    assert_eq!(tables, vec!["agent_nodes"]);

    let legacy = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE agent_events (id INTEGER)")
        .execute(legacy.pool())
        .await
        .unwrap();
    assert_eq!(
        run_migrations(legacy.pool())
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::Conflict
    );
    let legacy_tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    ).fetch_all(legacy.pool()).await.unwrap();
    assert_eq!(legacy_tables, vec!["agent_events"]);
}

#[tokio::test]
async fn computer_directory_lifecycle_unique_names_and_strict_owner_isolation() {
    let h = TestHarness::start(ConnectionsConfig {
        preview_base_url: None,
        callback_origin: None,
        cloud_auth_url: None,
    })
    .await;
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
async fn two_computers_relay_http_preview_oauth_and_offline_isolation() {
    let h = TestHarness::start(ConnectionsConfig {
        preview_base_url: Some("https://preview.example.test/".into()),
        callback_origin: Some("https://cloud.example.test".into()),
        cloud_auth_url: None,
    })
    .await;
    let comp_a = h.create_computer("alice-token", "Studio-A").await;
    let comp_b = h.create_computer("alice-token", "Studio-B").await;
    let (id_a, id_b) = (comp_a.node.node_id.clone(), comp_b.node.node_id.clone());
    let lease_a = h
        .register_computer(&id_a, &comp_a.credential.token, None)
        .await;
    let lease_b = h
        .register_computer(&id_b, &comp_b.credential.token, None)
        .await;
    let host_a = h
        .connect_host(
            "comp_a",
            ConnectionAuth {
                node_id: id_a.clone(),
                token: lease_a.lease_token,
            },
        )
        .await;
    let host_b = h
        .connect_host(
            "comp_b",
            ConnectionAuth {
                node_id: id_b.clone(),
                token: lease_b.lease_token,
            },
        )
        .await;

    for (target, expected) in [(&id_a, "comp_a"), (&id_b, "comp_b")] {
        let (s, b) = h
            .call::<()>(
                Method::GET,
                "/v1/workspace/info",
                Some("alice-token"),
                Some(target),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(decode_success::<Value>(&b)["computer"], expected);
    }
    for foreign in ["bob-token", "admin-token"] {
        let (s, _) = h
            .call::<()>(
                Method::GET,
                "/v1/workspace/info",
                Some(foreign),
                Some(&id_a),
                None,
            )
            .await;
        assert!(matches!(s, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND));
    }

    let prep_req = FilePreviewPrepareRequest {
        source: FilePreviewSource::SessionPath {
            session_id: "sess-1".into(),
            path: "index.html".into(),
        },
    };
    let (ps, pb) = h
        .call(
            Method::POST,
            "/v1/file-previews",
            Some("alice-token"),
            Some(&id_a),
            Some(&prep_req),
        )
        .await;
    assert_eq!(ps, StatusCode::OK);
    let desc: FilePreviewDescriptor = decode_success(&pb);
    assert_eq!(desc.preview_id, host_a.preview_id);
    let preview_host = url::Url::parse(desc.resource_base_url.as_deref().unwrap())
        .unwrap()
        .host_str()
        .unwrap()
        .to_owned();
    assert!(preview_host.starts_with("r-") && preview_host.ends_with(".preview.example.test"));

    let pget = h
        .client
        .get(format!("{}/index.html", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .send()
        .await
        .unwrap();
    assert_eq!(pget.status(), StatusCode::OK);
    assert_eq!(
        pget.bytes().await.unwrap().as_ref(),
        b"preview-bytes-comp_a"
    );
    let ppost = h
        .client
        .post(format!("{}/index.html", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .send()
        .await
        .unwrap();
    assert_eq!(ppost.status(), StatusCode::FORBIDDEN);

    let mcp_req = McpAuthenticationStartRequest {
        node_id: None,
        server: McpDefinitionRef::Plugin {
            install_id: PluginInstallId("test-plugin".into()),
        },
        config: McpOAuthConfig {
            scopes: vec!["read".into()],
            ..Default::default()
        },
        client_secret: None,
    };
    assert_eq!(
        h.call(
            Method::POST,
            "/v1/mcp/servers/auth/start",
            Some("alice-token"),
            Some(&id_a),
            Some(&mcp_req)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        h.call::<()>(
            Method::GET,
            "/v1/mcp/oauth/callback?state=oauth-state-1&code=abc",
            None,
            None,
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(host_a.oauth_callbacks.load(Ordering::SeqCst), 1);
    assert!(!h
        .call::<()>(
            Method::GET,
            "/v1/mcp/oauth/callback?state=oauth-state-1&code=abc",
            None,
            None,
            None
        )
        .await
        .0
        .is_success());
    assert_eq!(host_a.oauth_callbacks.load(Ordering::SeqCst), 1);

    host_b.disconnect.cancel();
    let _ = host_b.task.await;
    let mut offline = StatusCode::OK;
    for _ in 0..40 {
        offline = h
            .call::<()>(
                Method::GET,
                "/v1/workspace/info",
                Some("alice-token"),
                Some(&id_b),
                None,
            )
            .await
            .0;
        if offline == StatusCode::SERVICE_UNAVAILABLE {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(offline, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        h.call::<()>(
            Method::GET,
            "/v1/workspace/info",
            Some("alice-token"),
            Some(&id_a),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn remote_desktop_websocket_routes_by_ticket_over_relay_media_stream() {
    let h = TestHarness::start(ConnectionsConfig {
        preview_base_url: None,
        callback_origin: None,
        cloud_auth_url: None,
    })
    .await;
    let comp_a = h.create_computer("alice-token", "Desktop-A").await;
    let id_a = comp_a.node.node_id.clone();
    let lease_a = h
        .register_computer(&id_a, &comp_a.credential.token, None)
        .await;
    let _host_a = h
        .connect_host(
            "comp_a",
            ConnectionAuth {
                node_id: id_a.clone(),
                token: lease_a.lease_token,
            },
        )
        .await;

    let open_req = DesktopOpenRequest {
        node_id: id_a.clone(),
        target_id: "target-1".into(),
        viewer_id: "viewer-1".into(),
        generation: "gen-1".into(),
        input_mode: BrowserInputMode::Control,
        controller_id: Some("viewer-1".into()),
        input_epoch: Some(1),
    };
    let (os, ob) = h
        .call(
            Method::POST,
            "/v1/desktop/open",
            Some("alice-token"),
            Some(&id_a),
            Some(&open_req),
        )
        .await;
    assert_eq!(os, StatusCode::OK);
    let grant: DesktopViewGrant = decode_success(&ob);
    assert_eq!(
        (grant.ticket.as_str(), grant.stream_id.as_str()),
        ("dt-secret-1", "ds-1")
    );

    let mut ws1 = h
        .open_desktop_ws("ds-1", "dt-secret-1", "alice-token")
        .await;
    let payload = b"RFB 003.008\n".to_vec();
    ws1.send(Message::Binary(payload.clone().into()))
        .await
        .unwrap();
    let echoed = loop {
        match tokio::time::timeout(Duration::from_secs(5), ws1.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
        {
            Message::Binary(bytes) => break bytes.to_vec(),
            Message::Ping(p) => ws1.send(Message::Pong(p)).await.unwrap(),
            Message::Pong(_) => continue,
            other => panic!("unexpected desktop WS frame: {other:?}"),
        }
    };
    assert_eq!(echoed, payload);

    let mut ws2 = h
        .open_desktop_ws("ds-1", "dt-secret-1", "alice-token")
        .await;
    let second_outcome = tokio::time::timeout(Duration::from_secs(3), ws2.next())
        .await
        .unwrap();
    assert!(matches!(
        second_outcome,
        None | Some(Ok(Message::Close(_))) | Some(Err(_))
    ));

    assert_eq!(
        h.call::<()>(
            Method::DELETE,
            &format!("/v1/computers/{id_a}"),
            Some("alice-token"),
            None,
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match ws1.next().await {
                None | Some(Ok(Message::Close(_))) | Some(Err(_)) => break true,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(other)) => panic!("expected close after revocation, got {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    assert!(closed);
}

#[tokio::test]
async fn computer_reports_offline_until_wss_relay_reconnects_after_disconnect_or_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("connections.db");
    let storage = SqliteStorage::new(db_path.to_str().unwrap()).await.unwrap();
    run_migrations(storage.pool()).await.unwrap();

    let server_v1 = ConnectionsServer::new(
        ConnectionsStore::new(storage.pool().clone()),
        Arc::new(TestAuthService),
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
    let h1 = TestHarness {
        addr: addr_v1,
        base_url: format!("http://{addr_v1}"),
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        shutdown: shutdown_v1.clone(),
    };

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
    let server_v2 = ConnectionsServer::new(
        ConnectionsStore::new(storage.pool().clone()),
        Arc::new(TestAuthService),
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
    let h2 = TestHarness {
        addr: addr_v2,
        base_url: format!("http://{addr_v2}"),
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        shutdown: shutdown_v2.clone(),
    };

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
