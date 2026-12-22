//! Local two-product acceptance: real product routers over the outbound relay socket.
use super::*;
use crate::connections_session::{ConnectionLeaseUpdate, RelayTlsTrust};
use crate::TalosApplicationRuntime;
use agent_protocol::CreateNodeRequest;
use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use std::fs;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use talos_gateway_http::{HttpServer, ProductRequestRouter, ProductRoute};
use talos_types::*;
use tower::ServiceExt;

async fn runtime(label: &str, owner: crate::LocalProduct) -> TalosApplicationRuntime {
    let mut config = Config::default();
    isolate_runtime_workspace(&mut config, label);
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.api_key = None;
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    config.storage.files.preview_base_url = Some("https://preview.example.test/".into());
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    super::mcp_tests::save(&config);
    crate::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&test_migrations_dir()),
        crate::SessionOwnershipPolicy::default(),
        owner,
        Default::default(),
    )
    .await
    .unwrap()
}
struct ProductAuth(&'static str);
#[async_trait::async_trait]
impl talos_auth::AuthService for ProductAuth {
    fn local_identity(&self, token: &str) -> talos_error::TalosResult<talos_auth::RequestIdentity> {
        if token != self.0 && token != "foreign-token" {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::Unauthenticated,
                "Unknown product credential.",
            ));
        }
        Ok(talos_auth::RequestIdentity {
            user_id: if token == "foreign-token" {
                "other-account".into()
            } else {
                "anonymous".into()
            },
            username: Some("anonymous".into()),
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
fn http(runtime: &TalosApplicationRuntime, token: &'static str) -> HttpServer {
    HttpServer::new(
        runtime.service.clone(),
        runtime.event_service.clone(),
        Arc::new(ProductAuth(token)),
        runtime.config.clone(),
        "127.0.0.1",
        0,
    )
    .with_auth_disabled(false)
}
async fn call<T: serde::de::DeserializeOwned>(
    router: axum::Router,
    path: &str,
    target: Option<&str>,
    params: impl serde::Serialize,
) -> T {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", "Bearer server-token");
    if let Some(target) = target {
        request = request.header("x-talos-computer", target)
    }
    let response = router
        .oneshot(
            request
                .body(Body::from(serde_json::to_vec(&params).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    match serde_json::from_slice::<ApiResponse<T>>(&body).unwrap() {
        ApiResponse::Success { data } => data,
        ApiResponse::Error { error } => panic!(
            "Product API {path} ({}) failed with {:?}",
            std::any::type_name::<T>(),
            error.code
        ),
    }
}
#[tokio::test]
async fn server_routes_personal_product_and_preview_without_copying_its_business_data() {
    let server = runtime("relay-server-product", crate::LocalProduct::Server).await;
    let host = runtime("relay-personal-product", crate::LocalProduct::Desktop).await;
    let actor = talos_auth::Actor::regular("anonymous").with_username(Some("anonymous".into()));
    let conn_storage = talos_storage::SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    talos_connections::run_migrations(conn_storage.pool())
        .await
        .unwrap();
    let connections = talos_connections::ConnectionsServer::new(
        talos_connections::ConnectionsStore::new(conn_storage.pool().clone()),
        Arc::new(ProductAuth("server-token")),
        talos_connections::ConnectionsConfig {
            preview_base_url: Some("https://preview.example.test/".into()),
            callback_origin: Some(server.config.cloud.agent_base_url.clone()),
            ..Default::default()
        },
    );
    let directory = connections.directory().clone();
    let created = directory
        .create_computer(
            &actor,
            CreateNodeRequest {
                display_name: "Personal product".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let credential = ConnectionAuth {
        node_id: created.credential.node_id,
        token: created.credential.token,
    };
    let registration = directory
        .register(&credential, ConnectionRegisterRequest { system_info: None })
        .await
        .unwrap();
    let relay = connections.relay().clone();
    let product = Arc::new(crate::server_product_routing::ServerProductRouter::new(
        server.service.nodes.clone(),
    ));
    let shutdown = CancellationToken::new();
    let server_router = connections.router(shutdown.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let served = server_router.clone();
    let ending = shutdown.clone();
    let listener_task = tokio::spawn(async move {
        axum::serve(listener, served)
            .with_graceful_shutdown(ending.cancelled_owned())
            .await
            .unwrap()
    });
    let (leases_tx, leases) = tokio::sync::watch::channel(Some(ConnectionLeaseUpdate {
        auth: ConnectionAuth {
            node_id: credential.node_id.clone(),
            token: registration.lease_token,
        },
        owner_user_id: actor.user_id.clone(),
        lease_expires_at: registration.lease_expires_at,
    }));
    // The fixture creates the registration directly; mirror its admitted local account.
    *host.host.local_owner.write().unwrap() = Some(actor.user_id.clone());
    let mut relay_stop = CancellationToken::new();
    let mut client = crate::relay_host::spawn_with_media(
        endpoint.clone(),
        RelayTlsTrust::default(),
        leases,
        http(&host, "native-token").router(),
        None,
        relay_stop.clone(),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let request = Request::builder()
                .uri("/v1/files")
                .body(Body::empty())
                .unwrap();
            if relay
                .forward(&actor, &credential.node_id, request)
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
    // Product selectors name the registered computer outside, and its protected
    // embedded Worker inside. REST and generic dispatch share this translation.
    for query in [String::new(), format!("?nodeId={}", credential.node_id)] {
        let response = server_router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/workspace/info{query}"))
                    .header("authorization", "Bearer server-token")
                    .header("x-talos-computer", &credential.node_id)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let info: ApiResponse<WorkspaceInfoResponse> = serde_json::from_slice(&bytes).unwrap();
        let ApiResponse::Success { data } = info else {
            panic!("Personal workspace was not routed to its embedded Worker")
        };
        assert_eq!(
            data.user_workspace_dir,
            host.service
                .workspace_info(&actor, WorkspaceInfoRequest::default())
                .await
                .unwrap()
                .user_workspace_dir
        );
    }
    let _: WorkspaceInfoResponse = call(
        server_router.clone(),
        "/v1/app/request",
        Some(&credential.node_id),
        talos_app_protocol::requests::ClientRequestParams::WorkspaceInfo(WorkspaceInfoRequest {
            node_id: Some(credential.node_id.clone()),
        }),
    )
    .await;
    use talos_sdk::GatewayClient;
    let mut selected = talos_sdk::AppServerClient::connect_product_http(
        &endpoint,
        "server-token".into(),
        credential.node_id.clone(),
        None,
    )
    .unwrap();
    let file = selected
        .upload_file(
            FileUploadRequest {
                filename: "picture.png".into(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: Default::default(),
            },
            axum::body::Bytes::from_static(b"\x89PNG\r\n\x1a\n"),
        )
        .await
        .unwrap()
        .file;
    assert!(server
        .service
        .files
        .read(
            &actor,
            FileReadRequest {
                file_id: file.file_id.clone()
            }
        )
        .await
        .is_err());
    let cloud_file = server
        .service
        .files
        .upload(
            &actor,
            FileUploadRequest {
                filename: "cloud-file.png".into(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: Default::default(),
            },
            Box::pin(futures_util::stream::iter([Ok(
                axum::body::Bytes::from_static(b"\x89PNG\r\n\x1a\ncloud-file"),
            )])),
        )
        .await
        .unwrap()
        .file;
    let rejected = reqwest::Client::new()
        .delete(format!("{endpoint}/v1/files/{}", cloud_file.file_id))
        .bearer_auth("server-token")
        .header("x-talos-source-peer", "retired-host")
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(server
        .service
        .files
        .read(
            &actor,
            FileReadRequest {
                file_id: cloud_file.file_id
            }
        )
        .await
        .is_ok());
    let full = selected
        .read_file_content(FileReadRequest {
            file_id: file.file_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(full.data.as_ref(), b"\x89PNG\r\n\x1a\n");
    let foreign = host
        .service
        .files
        .upload(
            &talos_auth::Actor::regular("foreign-file-owner"),
            FileUploadRequest {
                filename: "foreign.png".into(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: Default::default(),
            },
            Box::pin(futures_util::stream::iter([Ok(
                axum::body::Bytes::from_static(b"\x89PNG\r\n\x1a\nprivate"),
            )])),
        )
        .await
        .unwrap()
        .file;
    assert!(selected
        .read_file(FileReadRequest {
            file_id: foreign.file_id.clone()
        })
        .await
        .is_err());
    assert!(selected
        .update_file(FileUpdateRequest {
            file_id: foreign.file_id.clone(),
            tags: Some(vec!["forbidden".into()]),
            metadata: None
        })
        .await
        .is_err());
    assert!(selected
        .delete_file(FileDeleteRequest {
            file_id: foreign.file_id
        })
        .await
        .is_err());
    let mut foreign_client = talos_sdk::AppServerClient::connect_product_http(
        &endpoint,
        "foreign-token".into(),
        credential.node_id.clone(),
        None,
    )
    .unwrap();
    assert!(foreign_client
        .read_file(FileReadRequest {
            file_id: file.file_id.clone()
        })
        .await
        .is_err());
    let forged = http(&host, "native-token")
        .router()
        .oneshot(
            Request::builder()
                .uri("/v1/files")
                .header("authorization", "Bearer server-token")
                .header("x-talos-relay-identity", "anonymous")
                .header("x-talos-actor", "anonymous")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forged.status(), axum::http::StatusCode::UNAUTHORIZED);
    let updated: FileUpdateResponse = call(
        server_router.clone(),
        "/v1/app/request",
        Some(&credential.node_id),
        talos_app_protocol::requests::ClientRequestParams::FileUpdate(FileUpdateRequest {
            file_id: file.file_id.clone(),
            tags: Some(vec!["changed-through-server".into()]),
            metadata: None,
        }),
    )
    .await;
    assert_eq!(updated.file.tags, vec!["changed-through-server"]);
    assert_eq!(
        host.service
            .files
            .read(
                &actor,
                FileReadRequest {
                    file_id: file.file_id.clone()
                }
            )
            .await
            .unwrap()
            .file
            .tags,
        vec!["changed-through-server"]
    );
    let descriptor: FilePreviewDescriptor = call(
        server_router.clone(),
        "/v1/app/request",
        Some(&credential.node_id),
        talos_app_protocol::requests::ClientRequestParams::FilePreviewPrepare(
            FilePreviewPrepareRequest {
                source: FilePreviewSource::File {
                    node_id: None,
                    file_id: file.file_id.clone(),
                },
            },
        ),
    )
    .await;
    let base = reqwest::Url::parse(descriptor.resource_base_url.as_ref().unwrap()).unwrap();
    let routing =
        talos_gateway_http::PersonalPreviewRoute::new(&credential.node_id, &descriptor.preview_id)
            .unwrap();
    assert_eq!(
        base.host_str().unwrap(),
        format!("{}.preview.example.test", routing.host_label())
    );
    assert_eq!(base.path(), "/");
    let response = server_router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{}{}", base.path(), descriptor.entry_path))
                .header("host", base.host_str().unwrap())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
        b"\x89PNG\r\n\x1a\n"
    );
    let other = talos_auth::Actor::regular("another-account");
    assert!(relay
        .forward(
            &other,
            &credential.node_id,
            Request::builder()
                .uri("/v1/files")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .is_err());
    assert!(relay
        .forward_preview(
            &credential.node_id,
            Request::builder()
                .method("POST")
                .uri("/v1/file-previews/resources/guess/path")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .is_err());
    let closed: FilePreviewCloseResponse = call(
        server_router.clone(),
        "/v1/file-previews/close",
        Some(&credential.node_id),
        FilePreviewCloseRequest {
            preview_id: descriptor.preview_id.clone(),
        },
    )
    .await;
    assert!(closed.closed);
    let response = server_router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{}{}", base.path(), descriptor.entry_path))
                .header("host", base.host_str().unwrap())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    assert!(server
        .service
        .files
        .read(
            &actor,
            FileReadRequest {
                file_id: file.file_id.clone()
            }
        )
        .await
        .is_err());
    let preview_dir = tempfile::tempdir().unwrap();
    fs::write(
        preview_dir.path().join("index.html"),
        br#"<html><script src="/asset.js"></script></html>"#,
    )
    .unwrap();
    fs::write(
        preview_dir.path().join("asset.js"),
        b"window.relayAssetLoaded=true;",
    )
    .unwrap();
    host.session_store
        .insert_session_record(&talos_store::session::SessionRecord {
            id: "personal-html-preview".into(),
            session_kind: SessionKind::Standard,
            agent_id: "talos".into(),
            execution_node_id: "embedded".into(),
            tree_root_session_id: None,
            workspace_id: "default".into(),
            title: "HTML preview".into(),
            user_id: actor.user_id.clone(),
            source_type: talos_types::talos::SessionSourceType::System,
            source_provider: talos_types::talos::SessionSourceProvider::System,
            environment: None,
            created_at: 1,
            last_activity: 1,
            message_count: 0,
            latest_turn_seq: 0,
            usage: Default::default(),
            conf: Default::default(),
            project_id: None,
            current_directory: Some(preview_dir.path().to_owned()),
            pinned: false,
        })
        .await
        .unwrap();
    let preview_model = talos_types::resolve_default_model_selection(&host.config.llm).unwrap();
    host.worker
        .as_ref()
        .expect("Personal desktop host owns an embedded Worker")
        .environment()
        .session_display(
            agent_protocol::WorkerEnvironmentContext {
                user_id: actor.user_id.clone(),
                username: None,
                workspace_id: Some("default".into()),
            },
            agent_protocol::SessionDisplayRequest {
                session_id: "personal-html-preview".into(),
                agent_id: "talos".into(),
                initial_title: "HTML preview".into(),
                settings: Some(agent_protocol::SessionSettings {
                    model_selection: Some(preview_model),
                    current_directory: Some(preview_dir.path().to_string_lossy().into_owned()),
                    ..Default::default()
                }),
                initial_statistics: Some(agent_protocol::SessionStatistics {
                    created_at: 1,
                    last_activity: 1,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let html: FilePreviewDescriptor = call(
        server_router.clone(),
        "/v1/file-previews",
        Some(&credential.node_id),
        FilePreviewPrepareRequest {
            source: FilePreviewSource::SessionPath {
                session_id: "personal-html-preview".into(),
                path: "index.html".into(),
            },
        },
    )
    .await;
    let origin = reqwest::Url::parse(html.resource_base_url.as_ref().unwrap()).unwrap();
    let response = server_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/asset.js")
                .header("host", origin.host_str().unwrap())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
        b"window.relayAssetLoaded=true;"
    );
    let forged = talos_gateway_http::PersonalPreviewRoute::new(
        &credential.node_id,
        &uuid::Uuid::new_v4().to_string(),
    )
    .unwrap();
    let response = server_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/asset.js")
                .header(
                    "host",
                    format!("{}.preview.example.test", forged.host_label()),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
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
            fs::read_to_string(oauth_home.path().join("port")).unwrap()
        );
        let imported = host
            .worker
            .as_ref()
            .unwrap()
            .plugin_manager()
            .import_mcp_server(McpServerImportRequest {
                node_id: None,
                json: serde_json::json!({"name":"relayed_oauth","url":issuer}).to_string(),
                name: None,
                enable: Some(true),
                conflict_policy: PluginInstallConflictPolicy::Reject,
            })
            .await
            .unwrap();
        let started: McpAuthenticationStartResponse = call(
            server_router.clone(),
            "/v1/app/request",
            Some(&credential.node_id),
            talos_app_protocol::requests::ClientRequestParams::McpAuthenticationStart(
                McpAuthenticationStartRequest {
                    node_id: None,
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
        .await;
        let browser = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let authorization = browser
            .get(&started.authorization_url)
            .send()
            .await
            .unwrap();
        let callback =
            reqwest::Url::parse(authorization.headers()["location"].to_str().unwrap()).unwrap();
        let expected = reqwest::Url::parse(&server.config.cloud.agent_base_url).unwrap();
        assert_eq!(callback.host_str(), expected.host_str());
        let response = server_router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{}?{}", callback.path(), callback.query().unwrap()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            fs::read_to_string(oauth_home.path().join("exchange-count")).unwrap(),
            "1"
        );
        // ConnectionsServer consumes each OAuth state once, so test invalid issuer on a fresh start.
        let started_wrong: McpAuthenticationStartResponse = call(
            server_router.clone(),
            "/v1/app/request",
            Some(&credential.node_id),
            talos_app_protocol::requests::ClientRequestParams::McpAuthenticationStart(
                McpAuthenticationStartRequest {
                    node_id: None,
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
        .await;
        let auth_wrong = browser
            .get(&started_wrong.authorization_url)
            .send()
            .await
            .unwrap();
        let mut wrong =
            reqwest::Url::parse(auth_wrong.headers()["location"].to_str().unwrap()).unwrap();
        let pairs: Vec<_> = wrong
            .query_pairs()
            .map(|(key, value)| {
                (
                    key.to_string(),
                    if key == "iss" {
                        "https://wrong.invalid".into()
                    } else {
                        value.to_string()
                    },
                )
            })
            .collect();
        wrong.query_pairs_mut().clear().extend_pairs(pairs);
        let response = server_router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{}?{}", wrong.path(), wrong.query().unwrap()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
        let server_credentials = server
            .config
            .talos_paths()
            .talos_home
            .join("mcp-credentials");
        assert!(
            !server_credentials.exists()
                || fs::read_dir(server_credentials).unwrap().next().is_none()
        );
        let host_credentials = host.config.talos_paths().talos_home.join("mcp-credentials");
        assert!(fs::read_dir(host_credentials).unwrap().next().is_some());
    }
    // Reattach the same registered Host without copying personal state to the Server.
    relay_stop.cancel();
    client.abort();
    let _ = client.await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while selected
            .read_file(FileReadRequest {
                file_id: file.file_id.clone(),
            })
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(server
        .service
        .files
        .read(
            &actor,
            FileReadRequest {
                file_id: file.file_id.clone()
            }
        )
        .await
        .is_err());
    relay_stop = CancellationToken::new();
    client = crate::relay_host::spawn_with_media(
        endpoint.clone(),
        RelayTlsTrust::default(),
        leases_tx.subscribe(),
        http(&host, "native-token").router(),
        None,
        relay_stop.clone(),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if selected
                .read_file(FileReadRequest {
                    file_id: file.file_id.clone(),
                })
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
    let cloud_node_id = uuid::Uuid::new_v4().to_string();
    {
        use talos_store::node::{AgentNodeStore, CreateNodeParams, RegisterNodeParams};
        let now_at = chrono::Utc::now().timestamp();
        let cred_hash = [1_u8; 32];
        server
            .host
            .stores
            .nodes
            .create(CreateNodeParams {
                node_id: cloud_node_id.clone(),
                owner_user_id: Some(actor.user_id.clone()),
                display_name: "Cloud product".into(),
                mode: NodeMode::Remote,
                endpoint: None,
                credential_hash: Some(cred_hash),
                credential_expires_at: Some(now_at + 3600),
                now_at,
            })
            .await
            .unwrap();
        server
            .host
            .stores
            .nodes
            .register(RegisterNodeParams {
                node_type: NodeType::Managed,
                system_info: None,
                node_id: cloud_node_id.clone(),
                expected_credential_hash: cred_hash,
                lease_token_hash: [2_u8; 32],
                lease_expires_at: now_at + 90,
                now_at,
            })
            .await
            .unwrap();
    }
    assert!(matches!(
        product
            .route(
                actor.clone(),
                cloud_node_id,
                Request::builder()
                    .uri("/v1/files")
                    .body(Body::empty())
                    .unwrap()
            )
            .await
            .unwrap(),
        ProductRoute::Local(_)
    ));
    selected
        .delete_file(FileDeleteRequest {
            file_id: file.file_id.clone(),
        })
        .await
        .unwrap();
    assert!(host
        .service
        .files
        .read(
            &actor,
            FileReadRequest {
                file_id: file.file_id.clone()
            }
        )
        .await
        .is_err());
    let retained_file = host
        .service
        .files
        .upload(
            &actor,
            FileUploadRequest {
                filename: "retained-after-revoke.png".into(),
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
    assert_eq!(
        selected
            .read_file(FileReadRequest {
                file_id: retained_file.file_id.clone()
            })
            .await
            .unwrap()
            .file
            .file_id,
        retained_file.file_id
    );
    let lease = leases_tx.borrow().as_ref().unwrap().auth.clone();
    directory.unregister(&lease).await.unwrap();
    let revoked = selected
        .read_file(FileReadRequest {
            file_id: retained_file.file_id.clone(),
        })
        .await
        .unwrap_err();
    // The socket may still be closing when the revoked lease is checked.
    assert!(matches!(
        revoked.error_code(),
        talos_error::ErrorCode::ServiceUnavailable | talos_error::ErrorCode::Unauthenticated
    ));
    assert_eq!(
        host.service
            .files
            .read_content(
                &actor,
                FileReadRequest {
                    file_id: retained_file.file_id,
                }
            )
            .await
            .unwrap()
            .bytes
            .as_ref(),
        b"\x89PNG\r\n\x1a\n"
    );
    leases_tx.send(None).unwrap();
    relay_stop.cancel();
    client.abort();
    shutdown.cancel();
    listener_task.await.unwrap();
    host.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}
