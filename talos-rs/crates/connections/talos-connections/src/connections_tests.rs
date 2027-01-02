#[path = "connections_edge_tests.rs"]
mod edge_tests;

#[path = "connections_lifecycle_tests.rs"]
mod lifecycle_tests;

#[path = "connections_lease_tests.rs"]
mod lease_tests;

#[path = "connections_scale_tests.rs"]
mod scale_tests;

#[path = "connections_origin_tests.rs"]
mod origin_tests;

#[path = "connections_route_quota_tests.rs"]
mod route_quota_tests;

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
    collections::{HashMap, HashSet},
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
    CloudSessionCache, CloudSessionCacheManager,
};
use talos_error::ErrorCode;
use talos_sdk::computer_routes::HEADER_ROUTE_DEVICE_PROOF;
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

#[path = "../tests/support/native.rs"]
mod native;
use native::{enrollment, sign_native_binding, TestCloudAuth};

struct TestHarness {
    addr: std::net::SocketAddr,
    base_url: String,
    client: reqwest::Client,
    shutdown: CancellationToken,
    store: ConnectionsStore,
    _cloud_auth: Option<TestCloudAuth>,
    enrolled: tokio::sync::Mutex<HashSet<String>>,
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
    fn attach_server(
        addr: std::net::SocketAddr,
        client: reqwest::Client,
        shutdown: CancellationToken,
        store: ConnectionsStore,
        cloud_auth: Option<TestCloudAuth>,
    ) -> Self {
        Self {
            addr,
            base_url: format!("http://{addr}"),
            client,
            shutdown,
            store,
            _cloud_auth: cloud_auth,
            enrolled: tokio::sync::Mutex::new(HashSet::new()),
        }
    }

    async fn start(config: ConnectionsConfig) -> Self {
        Self::start_with(config, None, None, None).await
    }

    async fn start_with(
        config: ConnectionsConfig,
        auth: Option<Arc<dyn AuthService>>,
        cloud_login: Option<Arc<CloudLoginService>>,
        webui_dir: Option<PathBuf>,
    ) -> Self {
        let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap();
        run_device_migrations(storage.pool()).await.unwrap();
        let store = ConnectionsStore::new(storage.pool().clone());
        let (auth, cloud_auth) = match auth {
            Some(auth) => (auth, None),
            None => {
                let cloud = TestCloudAuth::start().await;
                (cloud.service(), Some(cloud))
            }
        };
        let mut server =
            ConnectionsServer::new(store.clone(), auth, config).with_webui_dir(webui_dir);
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
        Self::attach_server(addr, client, shutdown, store, cloud_auth)
    }

    async fn enroll_device(&self, token: &str, computer_id: &str) {
        let mut enrolled = self.enrolled.lock().await;
        if enrolled.contains(token) {
            return;
        }
        let (body, proof) = enrollment(token, computer_id).await;
        let device_key_id = &body.device_key_id;
        let resp = self
            .client
            .post(format!(
                "{}/v1/computers/{computer_id}/resolve",
                self.base_url
            ))
            .bearer_auth(token)
            .header(HEADER_DEVICE_KEY_ID, device_key_id)
            .header(HEADER_ROUTE_DEVICE_PROOF, &proof)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "device enrollment via /resolve must succeed"
        );
        enrolled.insert(token.to_owned());
    }

    async fn native_request(
        &self,
        method: Method,
        path_and_query: &str,
        token: &str,
        computer_id: &str,
        body: Option<&[u8]>,
        content_type: Option<&str>,
        range: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let binding = talos_types::computer_request_binding(
            method.as_str(),
            path_and_query,
            body.unwrap_or_default(),
            content_type.unwrap_or_default(),
            range.unwrap_or_default(),
        );
        let (device_key_id, proof) = sign_native_binding(token, computer_id, &binding).await;
        let mut req = self
            .client
            .request(method, format!("{}{path_and_query}", self.base_url))
            .bearer_auth(token)
            .header("x-talos-computer", computer_id)
            .header(HEADER_NEGOTIATED_NATIVE_FALLBACK, "native")
            .header(HEADER_DEVICE_KEY_ID, device_key_id)
            .header(HEADER_ROUTE_DEVICE_PROOF, proof);
        if let Some(ct) = content_type {
            req = req.header(reqwest::header::CONTENT_TYPE, ct);
        }
        if let Some(r) = range {
            req = req.header(reqwest::header::RANGE, r);
        }
        if let Some(bytes) = body {
            req = req.body(bytes.to_vec());
        }
        req
    }

    async fn native_json_request<B: Serialize>(
        &self,
        method: Method,
        path_and_query: &str,
        token: &str,
        computer_id: &str,
        body: &B,
    ) -> reqwest::RequestBuilder {
        let encoded = serde_json::to_vec(body).unwrap();
        self.native_request(
            method,
            path_and_query,
            token,
            computer_id,
            Some(&encoded),
            Some("application/json"),
            None,
        )
        .await
    }

    async fn call<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        computer: Option<&str>,
        body: Option<&B>,
    ) -> (StatusCode, Vec<u8>) {
        let req = match (token, computer) {
            (Some(t), Some(c)) => {
                let encoded = body.map(|b| serde_json::to_vec(b).unwrap());
                let content_type = encoded.as_ref().map(|_| "application/json");
                self.native_request(method, path, t, c, encoded.as_deref(), content_type, None)
                    .await
            }
            _ => {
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
                req
            }
        };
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
        let created: CreatedNode = decode_success(&bytes);
        self.enroll_device(token, &created.node.node_id).await;
        created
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

    async fn open_desktop_ws_with_proof(
        &self,
        stream_id: &str,
        ticket: &str,
        token: &str,
        device_proof: Option<&str>,
    ) -> WsSocket {
        let mut req = format!("ws://{}/v1/desktop/stream?streamId={stream_id}", self.addr)
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("origin", format!("http://{}", self.addr).parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let payload = match device_proof {
            Some(proof) => {
                json!({ "ticket": ticket, "accessToken": token, "deviceProof": proof })
            }
            None => json!({ "ticket": ticket, "accessToken": token }),
        };
        ws.send(Message::Text(payload.to_string().into()))
            .await
            .unwrap();
        ws
    }

    async fn open_desktop_ws(
        &self,
        computer_id: &str,
        stream_id: &str,
        ticket: &str,
        token: &str,
    ) -> WsSocket {
        let uri = format!("/v1/desktop/stream?streamId={stream_id}");
        let binding = talos_types::computer_request_binding("GET", &uri, ticket.as_bytes(), "", "");
        let (_, proof) = sign_native_binding(token, computer_id, &binding).await;
        self.open_desktop_ws_with_proof(stream_id, ticket, token, Some(&proof))
            .await
    }

    async fn connect_host(&self, label: &'static str, auth: ConnectionAuth) -> MockHostHandle {
        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("ws://{}/talos/product/connect", self.addr))
                .await
                .unwrap();
        send_host_frame(
            &mut socket,
            HostToRelay::hello(format!("host-{label}"), auth.clone()),
        )
        .await;
        let computer_id = auth.node_id.clone();
        assert!(matches!(
            next_relay_frame(&mut socket).await,
            Some(RelayToHost::Ready {
                version: RELAY_VERSION,
                ..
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
                            RelayToHost::RequestHead { head } => { pending_http.insert(head.stream_id, head); }
                            RelayToHost::Data { stream_id, sequence, data } => {
                                send_host_frame(&mut socket, HostToRelay::Window { stream_id, acknowledged: sequence }).await;
                                if let Some(seq) = media_seq.get_mut(&stream_id) {
                                    *seq += 1;
                                    send_host_frame(&mut socket, HostToRelay::Data { stream_id, sequence: *seq, data }).await;
                                }
                            }
                            RelayToHost::End { stream_id } => {
                                if let Some(head) = pending_http.remove(&stream_id) {
                                    handle_mock_http(&mut socket, label, &computer_id, &preview_id_for_task, &oauth_counter, head).await;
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
                            RelayToHost::Window { .. }
                            | RelayToHost::Failure { .. }
                            | RelayToHost::Ready { .. }
                            | RelayToHost::Error { .. } => {}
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
    computer_id: &str,
    preview_id: &str,
    oauth_counter: &AtomicUsize,
    head: talos_app_protocol::relay::RelayRequestHead,
) {
    use talos_app_protocol::relay::{build_preview_resource_base_url, RelayRouteRegistration};
    let stream_id = head.stream_id;
    let json_ct = || RelayHeader {
        name: "content-type".into(),
        value: "application/json".into(),
    };
    let text_ct = || RelayHeader {
        name: "content-type".into(),
        value: "text/plain".into(),
    };
    let (status, headers, route_registration, body) = match head.path_and_query.as_str() {
        "/v1/workspace/info" => {
            assert!(
                head.identity.0.user_id == "alice"
                    && head.identity.0.access_token.is_none()
                    && !head.identity.0.auth_disabled
            );
            (
                200,
                vec![json_ct()],
                None,
                serde_json::to_vec(&ApiResponse::success(json!({ "computer": label }))).unwrap(),
            )
        }
        "/v1/file-previews" => {
            let resource_base_url = head.preview_origin.as_deref().map(|origin| {
                build_preview_resource_base_url(origin, computer_id, preview_id).unwrap()
            });
            let desc = FilePreviewDescriptor {
                preview_id: preview_id.to_owned(),
                entry_path: "index.html".into(),
                resource_base_url,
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
                vec![json_ct()],
                None,
                serde_json::to_vec(&ApiResponse::success(desc)).unwrap(),
            )
        }
        p if p.starts_with("/v1/file-previews/resources/") => (
            200,
            vec![text_ct()],
            None,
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
            let reg = RelayRouteRegistration::from_mcp_oauth(&started).unwrap();
            (
                200,
                vec![json_ct()],
                Some(reg),
                serde_json::to_vec(&ApiResponse::success(started)).unwrap(),
            )
        }
        p if p.starts_with("/v1/mcp/oauth/callback") => {
            oauth_counter.fetch_add(1, Ordering::SeqCst);
            (
                200,
                vec![text_ct()],
                None,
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
            let reg = RelayRouteRegistration::from_desktop_grant(&grant).unwrap();
            (
                200,
                vec![json_ct()],
                Some(reg),
                serde_json::to_vec(&ApiResponse::success(grant)).unwrap(),
            )
        }
        _ => (404, vec![text_ct()], None, b"not found".to_vec()),
    };
    send_host_frame(
        socket,
        HostToRelay::ResponseHead {
            head: RelayResponseHead {
                stream_id,
                status,
                headers,
                route_registration,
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
        runtime_version: "0.1.0".into(),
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
async fn two_computers_relay_http_preview_oauth_and_offline_isolation() {
    let h = TestHarness::start(ConnectionsConfig {
        preview_base_url: Some("https://preview.example.test/".into()),
        callback_origin: Some("https://cloud.example.test".into()),
        cloud_auth_url: None,
        ..Default::default()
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

    // Unsigned Native product request without device proof is rejected.
    let unsigned = h
        .client
        .get(format!("{}/v1/workspace/info", h.base_url))
        .bearer_auth("alice-token")
        .header("x-talos-computer", &id_a)
        .send()
        .await
        .unwrap();
    assert_eq!(unsigned.status(), StatusCode::FORBIDDEN);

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
    // Enrolled foreign accounts with valid device proofs still fail owner isolation.
    for foreign in ["bob-token", "admin-token"] {
        let _ = h.create_computer(foreign, "Foreign-Own").await;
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
    assert!(
        desc.resource_base_url.is_none(),
        "signed Native routes must not expose unsigned preview subdomains"
    );

    let preview_route = PreviewSubdomainRoute::new(&id_a, &host_a.preview_id).unwrap();
    let preview_host = format!("{}.preview.example.test", preview_route.host_label());
    let pget = h
        .client
        .get(format!("{}/index.html", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .send()
        .await
        .unwrap();
    assert_eq!(pget.status(), StatusCode::SERVICE_UNAVAILABLE);
    let ppost = h
        .client
        .post(format!("{}/index.html", h.base_url))
        .header(reqwest::header::HOST, &preview_host)
        .send()
        .await
        .unwrap();
    assert_eq!(ppost.status(), StatusCode::SERVICE_UNAVAILABLE);

    let (auth_preview_s, auth_preview_b) = h
        .call::<()>(
            Method::GET,
            &format!(
                "/v1/file-previews/resources/{}/index.html",
                host_a.preview_id
            ),
            Some("alice-token"),
            Some(&id_a),
            None,
        )
        .await;
    assert_eq!(auth_preview_s, StatusCode::OK);
    assert_eq!(auth_preview_b, b"preview-bytes-comp_a");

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
        ..Default::default()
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

    // Missing deviceProof is rejected without consuming the ticket.
    let mut ws_unsigned = h
        .open_desktop_ws_with_proof("ds-1", "dt-secret-1", "alice-token", None)
        .await;
    let unsigned_outcome = tokio::time::timeout(Duration::from_secs(3), ws_unsigned.next())
        .await
        .unwrap();
    assert!(matches!(
        unsigned_outcome,
        None | Some(Ok(Message::Close(_))) | Some(Err(_))
    ));

    let mut ws1 = h
        .open_desktop_ws(&id_a, "ds-1", "dt-secret-1", "alice-token")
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
        .open_desktop_ws(&id_a, "ds-1", "dt-secret-1", "alice-token")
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
