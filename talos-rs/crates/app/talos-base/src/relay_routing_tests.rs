use super::*;
use crate::connections_session::{ConnectionLeaseUpdate, RelayTlsTrust};
use crate::TalosApplicationRuntime;
use axum::{body::Body, http::Request};
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message as WsMessage, RequestBuilderExt};
use serde::de::DeserializeOwned;
use serde_json::json;
use talos_gateway_http::HttpServer;
use talos_types::*;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

async fn build_runtime(
    label: &str,
    product: crate::LocalProduct,
    host_preview_base_url: Option<&str>,
) -> TalosApplicationRuntime {
    let mut config = Config::default();
    isolate_runtime_workspace(&mut config, label);
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.api_key = None;
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    config.storage.files.preview_base_url = host_preview_base_url.map(str::to_owned);
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    super::mcp_tests::save(&config);
    crate::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&test_migrations_dir()),
        crate::SessionOwnershipPolicy::default(),
        product,
        Default::default(),
    )
    .await
    .unwrap()
}

struct Phase2Auth;
#[async_trait::async_trait]
impl talos_auth::AuthService for Phase2Auth {
    fn local_identity(&self, token: &str) -> talos_error::TalosResult<talos_auth::RequestIdentity> {
        if token != "alice-token" {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::Unauthenticated,
                "Invalid token",
            ));
        }
        Ok(talos_auth::RequestIdentity {
            user_id: "alice".into(),
            username: Some("alice".into()),
            role: Default::default(),
            user_type: Default::default(),
            auth_disabled: false,
            access_token: Some(token.into()),
        })
    }

    async fn verify_access_token(
        &self,
        token: &str,
    ) -> talos_error::TalosResult<talos_auth::RequestIdentity> {
        self.local_identity(token)
    }

    async fn logout(&self, _: &talos_auth::RequestIdentity) -> talos_error::TalosResult<()> {
        Ok(())
    }
}

fn decode_api<T: DeserializeOwned>(bytes: &[u8]) -> T {
    match serde_json::from_slice::<ApiResponse<T>>(bytes).unwrap() {
        ApiResponse::Success { data } => data,
        ApiResponse::Error { error } => panic!("API failed with {:?}", error),
    }
}

async fn exercise_preview_and_oauth_for_product(
    label: &str,
    product: crate::LocalProduct,
    preview_base_url: Option<&str>,
) {
    let host_runtime = build_runtime(
        &format!("phase2-{label}"),
        product,
        Some("https://host-local.example.test/"),
    )
    .await;
    let actor = talos_auth::Actor::regular("alice").with_username(Some("alice".into()));

    let conn_storage = talos_storage::SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    talos_connections::run_migrations(conn_storage.pool())
        .await
        .unwrap();
    let connections = talos_connections::ConnectionsServer::new(
        talos_connections::ConnectionsStore::new(conn_storage.pool().clone()),
        Arc::new(Phase2Auth),
        talos_connections::ConnectionsConfig {
            preview_base_url: preview_base_url.map(str::to_owned),
            callback_origin: Some(host_runtime.config.cloud.agent_base_url.clone()),
            ..Default::default()
        },
    );
    let created = connections
        .directory()
        .create_computer(
            &actor,
            CreateNodeRequest {
                display_name: format!("Host-{label}"),
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let cred = ConnectionAuth {
        node_id: created.credential.node_id,
        token: created.credential.token,
    };
    let reg = connections
        .directory()
        .register(&cred, ConnectionRegisterRequest { system_info: None })
        .await
        .unwrap();

    let shutdown = CancellationToken::new();
    let server_router = connections.router(shutdown.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}");
    let stop_srv = shutdown.clone();
    let served = server_router.clone();
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, served)
            .with_graceful_shutdown(stop_srv.cancelled_owned())
            .await
            .unwrap();
    });

    let (_lease_tx, leases) = tokio::sync::watch::channel(Some(ConnectionLeaseUpdate {
        auth: ConnectionAuth {
            node_id: cred.node_id.clone(),
            token: reg.lease_token,
        },
        owner_user_id: actor.user_id.clone(),
        lease_expires_at: reg.lease_expires_at,
    }));
    *host_runtime.host.local_owner.write().unwrap() = Some(actor.user_id.clone());

    let host_router = HttpServer::new(
        host_runtime.gateway.clone(),
        Arc::new(Phase2Auth),
        host_runtime.config.clone(),
        "127.0.0.1",
        0,
    )
    .with_auth_disabled(false)
    .router();
    let relay_stop = CancellationToken::new();
    let relay_handle = crate::relay_host::spawn_with_media(
        endpoint.clone(),
        RelayTlsTrust::default(),
        leases,
        host_router,
        Some(talos_gateway_http::relay::desktop_media_handler(
            host_runtime.gateway.clone(),
        )),
        relay_stop.clone(),
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if connections
                .relay()
                .forward(
                    &actor,
                    &cred.node_id,
                    Request::builder()
                        .uri("/v1/files")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // 1. File Preview Prepare via BOTH direct HTTP (/v1/file-previews) and typed dispatch (/v1/app/request).
    let uploaded = host_runtime
        .service
        .files
        .upload(
            &actor,
            FileUploadRequest {
                filename: "preview.png".into(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: Default::default(),
            },
            Box::pin(futures_util::stream::iter([Ok(
                axum::body::Bytes::from_static(b"\x89PNG\r\n\x1a\n"),
            )])),
        )
        .await
        .unwrap()
        .file;

    let http_client = reqwest::Client::new();
    for (mode, path, body) in [
        (
            "direct-http",
            "/v1/file-previews",
            serde_json::to_vec(&FilePreviewPrepareRequest {
                source: FilePreviewSource::File {
                    file_id: uploaded.file_id.clone(),
                    node_id: None,
                },
            })
            .unwrap(),
        ),
        (
            "typed-dispatch",
            "/v1/app/request",
            serde_json::to_vec(
                &talos_app_protocol::requests::ClientRequestParams::FilePreviewPrepare(
                    FilePreviewPrepareRequest {
                        source: FilePreviewSource::File {
                            file_id: uploaded.file_id.clone(),
                            node_id: Some(cred.node_id.clone()),
                        },
                    },
                ),
            )
            .unwrap(),
        ),
    ] {
        let resp = http_client
            .post(format!("{endpoint}{path}"))
            .bearer_auth("alice-token")
            .header("x-talos-computer", &cred.node_id)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK, "{label}/{mode}");
        for (name, _) in resp.headers() {
            assert!(
                !name.as_str().contains("product-operation"),
                "{label}/{mode} leaked header {name}"
            );
        }
        let desc: FilePreviewDescriptor = decode_api(&resp.bytes().await.unwrap());
        if let Some(base) = preview_base_url {
            let expected_route =
                talos_gateway_http::PersonalPreviewRoute::new(&cred.node_id, &desc.preview_id)
                    .unwrap();
            let parsed_base = reqwest::Url::parse(base).unwrap();
            let expected_host = format!(
                "{}.{}",
                expected_route.host_label(),
                parsed_base.host_str().unwrap()
            );
            let actual_url = reqwest::Url::parse(desc.resource_base_url.as_ref().unwrap()).unwrap();
            assert_eq!(actual_url.host_str().unwrap(), expected_host);
        } else {
            assert!(
                desc.resource_base_url.is_none(),
                "{label}/{mode}: without preview_base_url, resource_base_url must be None"
            );
            let read_resp = http_client
                .post(format!("{endpoint}/v1/file-previews/read"))
                .bearer_auth("alice-token")
                .header("x-talos-computer", &cred.node_id)
                .json(&FilePreviewReadRequest {
                    preview_id: desc.preview_id.clone(),
                    resource_path: desc.entry_path.clone(),
                    offset: 0,
                    limit: 1024,
                })
                .send()
                .await
                .unwrap();
            assert_eq!(read_resp.status(), reqwest::StatusCode::OK);
        }
    }

    // 2. MCP OAuth Start via BOTH direct HTTP and typed dispatch (/v1/app/request).
    #[cfg(unix)]
    {
        let oauth_home = tempfile::tempdir().unwrap();
        let _issuer = super::mcp_credentials_tests::HttpPeer(
            std::process::Command::new("/usr/bin/python3")
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../action/mcp/tests/fixtures/oauth_server.py"),
                )
                .arg(oauth_home.path())
                .spawn()
                .unwrap(),
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while !oauth_home.path().join("port").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let issuer = format!(
            "http://127.0.0.1:{}/bearer",
            std::fs::read_to_string(oauth_home.path().join("port")).unwrap()
        );
        let imported = host_runtime
            .execution
            .as_ref()
            .unwrap()
            .plugin_manager()
            .import_mcp_server(McpServerImportRequest {
                node_id: None,
                json: json!({"name": format!("oauth_{label}"), "url": issuer}).to_string(),
                name: None,
                enable: Some(true),
                conflict_policy: PluginInstallConflictPolicy::Reject,
            })
            .await
            .unwrap();

        let browser = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for (idx, (mode, path, body)) in [
            (
                "direct-http",
                "/v1/mcp/servers/auth/start",
                serde_json::to_vec(&McpAuthenticationStartRequest {
                    node_id: None,
                    server: McpDefinitionRef::Plugin {
                        install_id: imported.install.id.clone(),
                    },
                    config: McpOAuthConfig {
                        scopes: vec!["read".into()],
                        ..Default::default()
                    },
                    client_secret: None,
                })
                .unwrap(),
            ),
            (
                "typed-dispatch",
                "/v1/app/request",
                serde_json::to_vec(
                    &talos_app_protocol::requests::ClientRequestParams::McpAuthenticationStart(
                        McpAuthenticationStartRequest {
                            node_id: Some(cred.node_id.clone()),
                            server: McpDefinitionRef::Plugin {
                                install_id: imported.install.id.clone(),
                            },
                            config: McpOAuthConfig {
                                scopes: vec!["read".into()],
                                ..Default::default()
                            },
                            client_secret: None,
                        },
                    ),
                )
                .unwrap(),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let resp = http_client
                .post(format!("{endpoint}{path}"))
                .bearer_auth("alice-token")
                .header("x-talos-computer", &cred.node_id)
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), reqwest::StatusCode::OK, "{label}/{mode}");
            for (name, _) in resp.headers() {
                assert!(
                    !name.as_str().contains("product-operation"),
                    "{label}/{mode} leaked header {name}"
                );
            }
            let started: McpAuthenticationStartResponse = decode_api(&resp.bytes().await.unwrap());
            let auth_resp = browser
                .get(&started.authorization_url)
                .send()
                .await
                .unwrap();
            let cb_url =
                reqwest::Url::parse(auth_resp.headers()["location"].to_str().unwrap()).unwrap();
            let cb_resp = server_router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("{}?{}", cb_url.path(), cb_url.query().unwrap()))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(cb_resp.status(), reqwest::StatusCode::OK, "{label}/{mode}");
            let count = std::fs::read_to_string(oauth_home.path().join("exchange-count")).unwrap();
            assert_eq!(count, (idx + 1).to_string());
        }
    }

    relay_stop.cancel();
    let _ = relay_handle.await;
    shutdown.cancel();
    let _ = srv_task.await;
    host_runtime.shutdown_host().await.unwrap();
}

async fn exercise_desktop_open_for_policy(label: &str, policy: RuntimePolicy) {
    use agent_protocol::{AgentFuture, EnvironmentContext, NodeEnvironment};
    use talos_browser::{
        BrowserAction, BrowserBackend, BrowserDispatch, BrowserFuture, BrowserRuntime,
    };
    use talos_service::{ExecutionCapabilities, NodeAccess, TalosService, TimelineEventService};
    use talos_store::{
        node::{NodeStore, SqliteNodeStore},
        project::{ProjectStore, SqliteProjectStore},
        session::{SessionStore, SqliteSessionStore},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct DesktopEchoBackend(std::net::SocketAddr);
    impl BrowserBackend for DesktopEchoBackend {
        fn desktop_available(&self) -> bool {
            true
        }
        fn desktop(&self) -> BrowserFuture<'_, tokio::net::TcpStream> {
            let addr = self.0;
            Box::pin(async move {
                tokio::net::TcpStream::connect(addr)
                    .await
                    .map_err(|e| talos_error::TalosError::internal_with_source("connect", e))
            })
        }
        fn readiness(&self, _: BrowserTargetKind) -> BrowserReadiness {
            BrowserReadiness::Ready
        }
        fn execute(
            &self,
            _: BrowserAction,
            _: BrowserDispatch,
        ) -> BrowserFuture<'_, McpCallToolResponse> {
            Box::pin(async {
                Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "unused",
                ))
            })
        }
        fn connect(&self, _: String) -> BrowserFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn disconnect(&self, _: String) -> BrowserFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn open_local(&self, _: String) -> BrowserFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn release_inputs(&self) -> BrowserFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn shutdown(&self) -> BrowserFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    struct DesktopEnv(Arc<BrowserRuntime>);
    macro_rules! env_arm {
        (desktop_open, ($params:ty), $result:ty, ($reserve:expr)) => {
            fn desktop_open(
                &self,
                context: EnvironmentContext,
                params: $params,
            ) -> AgentFuture<'_, talos_error::TalosResult<$result>> {
                Box::pin(async move { self.0.open_desktop(context.user_id, params).await })
            }
        };
        (browser, ($params:ty), $result:ty, ($reserve:expr)) => {
            fn browser(
                &self,
                context: EnvironmentContext,
                params: $params,
            ) -> AgentFuture<'_, talos_error::TalosResult<$result>> {
                Box::pin(async move { self.0.operate(context.user_id, params.operation).await })
            }
        };
        ($method:ident, ($($params:ty)?), $result:ty, ($reserve:expr)) => {
            fn $method(
                &self,
                _: EnvironmentContext,
                $(_: $params,)?
            ) -> AgentFuture<'_, talos_error::TalosResult<$result>> {
                Box::pin(async {
                    Err(talos_error::TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "unused",
                    ))
                })
            }
        };
    }
    macro_rules! impl_env {
        ($(($method:ident, ($($params:ty)?), $result:ty, ($reserve:expr)))*) => {
            $(env_arm!($method, ($($params)?), $result, ($reserve));)*
        };
    }
    impl NodeEnvironment for DesktopEnv {
        fn read_session_events(
            &self,
            _: agent_protocol::AgentSessionEventsParams,
        ) -> AgentFuture<'_, talos_error::TalosResult<agent_protocol::AgentSessionEventsResult>>
        {
            Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
        }
        fn read_execution_payload(
            &self,
            _: agent_protocol::AgentExecutionPayloadParams,
        ) -> AgentFuture<'_, talos_error::TalosResult<agent_protocol::AgentExecutionPayloadResult>>
        {
            Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
        }
        fn history_generation(
            &self,
            _: agent_protocol::AgentSessionContext,
        ) -> AgentFuture<'_, talos_error::TalosResult<Option<u64>>> {
            Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
        }
        agent_protocol::for_each_environment_method!(impl_env);
        fn upload_file_stream(
            &self,
            _: EnvironmentContext,
            _: talos_types::FileUploadRequest,
            _: agent_protocol::managed_files::FileByteStream,
        ) -> AgentFuture<'_, talos_error::TalosResult<talos_types::FileUploadResponse>> {
            Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
        }
        fn read_file_content(
            &self,
            _: EnvironmentContext,
            _: talos_types::FileReadRequest,
            _: u64,
        ) -> AgentFuture<'_, talos_error::TalosResult<agent_protocol::managed_files::FileContent>>
        {
            Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
        }
        fn worktree(
            &self,
            _: EnvironmentContext,
            _: talos_types::WorktreeRequest,
        ) -> AgentFuture<'_, talos_error::TalosResult<agent_protocol::WorktreeUpdateStream>>
        {
            Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
        }
    }

    let desktop_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let desktop_addr = desktop_listener.local_addr().unwrap();
    let desktop_stop = CancellationToken::new();
    let stop_accept = desktop_stop.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_accept.cancelled() => break,
                accepted = desktop_listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break; };
                    tokio::spawn(async move {
                        let mut buf = [0u8; 64];
                        if let Ok(n) = stream.read(&mut buf).await {
                            if &buf[..n] == b"RFB 003.008\n" {
                                let _ = stream.write_all(b"desktop:RFB-OK").await;
                            }
                        }
                        let mut drain = [0u8; 64];
                        while matches!(stream.read(&mut drain).await, Ok(n) if n > 0) {}
                    });
                }
            }
        }
    });

    let conn_storage = talos_storage::SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    talos_connections::run_migrations(conn_storage.pool())
        .await
        .unwrap();
    let connections = talos_connections::ConnectionsServer::new(
        talos_connections::ConnectionsStore::new(conn_storage.pool().clone()),
        Arc::new(Phase2Auth),
        talos_connections::ConnectionsConfig::default(),
    );
    let actor = talos_auth::Actor::regular("alice");
    let created = connections
        .directory()
        .create_computer(
            &actor,
            CreateNodeRequest {
                display_name: format!("Desktop-{label}"),
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let cred = ConnectionAuth {
        node_id: created.credential.node_id,
        token: created.credential.token,
    };
    let reg = connections
        .directory()
        .register(&cred, ConnectionRegisterRequest { system_info: None })
        .await
        .unwrap();

    let home = tempfile::tempdir().unwrap();
    let mut config =
        Config::default().with_runtime_paths(TalosPaths::from_home(home.path().to_path_buf()));
    config.apply_derived_paths();
    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions_impl = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let nodes_impl = Arc::new(SqliteNodeStore::new(&storage));
    nodes_impl
        .upsert_local(NodeStatus::Enabled, chrono::Utc::now().timestamp())
        .await
        .unwrap();
    let projects_impl = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let session_store: Arc<dyn SessionStore> = sessions_impl.clone();
    let project_store: Arc<dyn ProjectStore> = projects_impl;
    let media_stop = CancellationToken::new();
    let media = crate::desktop_relay::DesktopRelay::new(media_stop.clone());
    let browser = BrowserRuntime::new(
        home.path().to_path_buf(),
        BrowserHostKind::Docker,
        Arc::new(|| Ok(true)),
    )
    .unwrap();
    browser
        .set_backend(Arc::new(DesktopEchoBackend(desktop_addr)))
        .unwrap();
    let media_clone = media.clone();
    browser
        .set_desktop_connector(Arc::new(move |req| {
            let media = media_clone.clone();
            Box::pin(async move { media.attach_local_session(req).await })
        }))
        .unwrap();
    let generation = browser
        .snapshot()
        .expect("browser snapshot")
        .control
        .generation;
    let event_service = Arc::new(TimelineEventService::new());
    let auth_service: Arc<dyn talos_auth::AuthService> = Arc::new(Phase2Auth);
    let service = Arc::new(
        TalosService::with_execution_capabilities(
            NodeAccess::local(nodes_impl, Default::default()),
            session_store,
            project_store,
            event_service,
            config.clone(),
            auth_service.clone(),
            Arc::new(talos_auth::OpenModeUserService),
            ExecutionCapabilities::with_environment(Arc::new(DesktopEnv(browser))),
        )
        .unwrap()
        .with_runtime_policy(policy),
    );
    service
        .set_desktop_ingress(Arc::new(
            crate::application_desktop::ApplicationDesktopIngress {
                local: media,
                auth: auth_service.clone(),
            },
        ))
        .unwrap();

    let shutdown = CancellationToken::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}");
    let srv_stop = shutdown.clone();
    let router = connections.router(shutdown.clone());
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(srv_stop.cancelled_owned())
            .await
            .unwrap();
    });

    let (_lease_tx, leases) = tokio::sync::watch::channel(Some(ConnectionLeaseUpdate {
        auth: ConnectionAuth {
            node_id: cred.node_id.clone(),
            token: reg.lease_token,
        },
        owner_user_id: "alice".into(),
        lease_expires_at: reg.lease_expires_at,
    }));
    let gateway = Arc::new(talos_gateway::Gateway::new(service));
    let host_router =
        HttpServer::new(gateway.clone(), auth_service, config, "127.0.0.1", 0).router();
    let relay_stop = CancellationToken::new();
    let relay_handle = crate::relay_host::spawn_with_media(
        endpoint.clone(),
        RelayTlsTrust::default(),
        leases,
        host_router,
        Some(talos_gateway_http::relay::desktop_media_handler(gateway)),
        relay_stop.clone(),
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if connections
                .relay()
                .forward(
                    &actor,
                    &cred.node_id,
                    Request::builder()
                        .uri("/v1/files")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let http_client = reqwest::Client::new();
    let viewer_1 = uuid::Uuid::new_v4().to_string();
    let viewer_2 = uuid::Uuid::new_v4().to_string();
    for (mode, path, body) in [
        (
            "direct-http",
            "/v1/desktop/open",
            serde_json::to_vec(&DesktopOpenRequest {
                node_id: cred.node_id.clone(),
                target_id: "managed".into(),
                viewer_id: viewer_1,
                generation: generation.clone(),
                input_mode: BrowserInputMode::ReadOnly,
                controller_id: None,
                input_epoch: None,
            })
            .unwrap(),
        ),
        (
            "typed-dispatch",
            "/v1/app/request",
            serde_json::to_vec(
                &talos_app_protocol::requests::ClientRequestParams::DesktopOpen(
                    DesktopOpenRequest {
                        node_id: cred.node_id.clone(),
                        target_id: "managed".into(),
                        viewer_id: viewer_2,
                        generation,
                        input_mode: BrowserInputMode::ReadOnly,
                        controller_id: None,
                        input_epoch: None,
                    },
                ),
            )
            .unwrap(),
        ),
    ] {
        let resp = http_client
            .post(format!("{endpoint}{path}"))
            .bearer_auth("alice-token")
            .header("x-talos-computer", &cred.node_id)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let resp_bytes = resp.bytes().await.unwrap();
        assert_eq!(
            status,
            reqwest::StatusCode::OK,
            "{label}/{mode}: {}",
            String::from_utf8_lossy(&resp_bytes)
        );
        for (name, _) in &headers {
            assert!(
                !name.as_str().contains("product-operation"),
                "{label}/{mode} leaked header {name}"
            );
        }
        let grant: DesktopViewGrant = decode_api(&resp_bytes);
        let mut ws = reqwest::Client::builder()
            .http1_only()
            .build()
            .unwrap()
            .get(format!(
                "ws://{addr}/v1/desktop/stream?streamId={}",
                grant.stream_id
            ))
            .version(reqwest::Version::HTTP_11)
            .header(reqwest::header::ORIGIN, &endpoint)
            .upgrade()
            .send()
            .await
            .unwrap()
            .into_websocket()
            .await
            .unwrap();
        ws.send(WsMessage::Text(
            json!({ "ticket": grant.ticket, "accessToken": "alice-token" }).to_string(),
        ))
        .await
        .unwrap();
        ws.send(WsMessage::Binary(b"RFB 003.008\n".to_vec().into()))
            .await
            .unwrap();
        let echoed = loop {
            match tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
            {
                WsMessage::Binary(bytes) => break bytes.to_vec(),
                WsMessage::Ping(p) => ws.send(WsMessage::Pong(p)).await.unwrap(),
                WsMessage::Pong(_) => continue,
                other => panic!("unexpected desktop WS frame: {other:?}"),
            }
        };
        assert_eq!(echoed, b"desktop:RFB-OK");
        let _ = ws.close(reqwest_websocket::CloseCode::Normal, None).await;
    }

    super::cloud_grant_tests::assert_remote_browser_control(&endpoint, &cred.node_id).await;
    let denied = http_client
        .post(format!("{endpoint}/v1/browser"))
        .bearer_auth("alice-token")
        .header("x-talos-computer", &cred.node_id)
        .json(&BrowserRequest {
            node_id: Some(cred.node_id.clone()),
            operation: BrowserOperation::OpenLocal,
        })
        .send()
        .await
        .unwrap()
        .json::<ApiResponse<BrowserSnapshot>>()
        .await
        .unwrap();
    assert!(
        matches!(denied, ApiResponse::Error { error } if error.code == talos_error::ErrorCode::InvalidRequest)
    );

    relay_stop.cancel();
    let _ = relay_handle.await;
    media_stop.cancel();
    desktop_stop.cancel();
    shutdown.cancel();
    let _ = srv_task.await;
}

#[tokio::test]
async fn server_and_desktop_hosts_register_routes_and_handle_preview_with_and_without_origin() {
    exercise_preview_and_oauth_for_product(
        "server-with-origin",
        crate::LocalProduct::Server,
        Some("https://preview.example.test/"),
    )
    .await;
    exercise_preview_and_oauth_for_product(
        "desktop-without-origin",
        crate::LocalProduct::Desktop,
        None,
    )
    .await;
    exercise_desktop_open_for_policy("server", RuntimePolicy::SharedServer).await;
    exercise_desktop_open_for_policy("desktop", RuntimePolicy::PersonalDesktop).await;
}
