use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::{Path, RawQuery};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use serde_json::{json, Value};
use talos_sdk::{
    AppServerClient, ErrorCode, FilePreviewByteRange, FilePreviewCloseRequest,
    FilePreviewPrepareRequest, FilePreviewReadRequest, FilePreviewSource, GatewayClient,
    ServerCapabilities,
};

async fn serve(router: Router) -> (AppServerClient, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let client = AppServerClient::connect_computer_http(
        &origin,
        "synthetic-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();
    (client, server)
}

#[tokio::test]
async fn discovers_health_and_capabilities_without_computer_scope() {
    let router = Router::new()
        .route(
            "/v1/capabilities",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-token");
                assert!(!headers.contains_key("x-talos-computer"));
                Json(json!({
                    "status": "success",
                    "data": {
                        "relay": false,
                        "sessionArtifacts": false,
                        "swarm": false
                    }
                }))
            }),
        )
        .route(
            "/health",
            get(|headers: HeaderMap| async move {
                assert!(!headers.contains_key("x-talos-computer"));
                assert!(!headers.contains_key("authorization"));
                Json(json!({
                    "status": "healthy",
                    "service": "talos-gateway-http",
                    "timestamp": "2026-12-30T00:00:00Z",
                    "auth_enabled": true
                }))
            }),
        );
    let (client, server) = serve(router).await;
    let health = client.health().await.unwrap();
    assert_eq!(health.status, "healthy");
    assert!(health.auth_enabled);
    let caps = client.server_capabilities().await.unwrap();
    assert_eq!(
        caps,
        ServerCapabilities {
            computer_routes: None,
            relay: false,
            session_artifacts: false,
            swarm: false,
        }
    );
    server.abort();
}

#[tokio::test]
async fn preview_prepare_read_range_and_close_preserve_computer_scope() {
    let payload = b"Talos preview payload 0123456789abcdef";

    let router = Router::new()
        .route(
            "/v1/file-previews",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-token");
                assert_eq!(headers["x-talos-computer"], "computer-a");
                assert_eq!(body["source"]["kind"], "file");
                assert_eq!(body["source"]["fileId"], "demo-file");
                assert_eq!(body["source"]["nodeId"], "computer-a");
                Json(json!({
                    "status": "success",
                    "data": {
                        "previewId": "demo-preview-1",
                        "entryPath": "report.txt",
                        "resourceBaseUrl": null,
                        "document": null,
                        "expiresAt": 1893456000,
                        "metadata": {
                            "name": "report.txt",
                            "mimeType": "text/plain",
                            "sizeBytes": 38
                        }
                    }
                }))
            }),
        )
        .route(
            "/v1/file-previews/resources/:preview_id/:resource_path",
            get(
                move |headers: HeaderMap, Path((preview_id, resource_path)): Path<(String, String)>| async move {
                    assert_eq!(headers["authorization"], "Bearer synthetic-token");
                    assert_eq!(headers["x-talos-computer"], "computer-a");
                    assert_eq!(headers["x-talos-file-transfer"], "true");
                    assert_eq!(headers[header::RANGE], "bytes=0-15");
                    assert_eq!(preview_id, "demo-preview-1");
                    assert_eq!(resource_path, "report.txt");
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [
                            (header::CONTENT_TYPE, "text/plain"),
                            (header::CONTENT_RANGE, "bytes 0-15/38"),
                            (header::ACCEPT_RANGES, "bytes"),
                        ],
                        payload[..16].to_vec(),
                    )
                },
            ),
        )
        .route(
            "/v1/file-previews/read",
            post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-token");
                assert_eq!(headers["x-talos-computer"], "computer-a");
                assert_eq!(headers["x-talos-file-transfer"], "true");
                assert_eq!(body["previewId"], "demo-preview-1");
                assert_eq!(body["resourcePath"], "report.txt");
                assert_eq!(body["offset"], 16);
                assert_eq!(body["limit"], 22);
                Json(json!({
                    "status": "success",
                    "data": {
                        "offset": 16,
                        "dataBase64": base64::engine::general_purpose::STANDARD.encode(&payload[16..]),
                        "metadata": {
                            "name": "report.txt",
                            "mimeType": "text/plain",
                            "sizeBytes": 38
                        }
                    }
                }))
            }),
        )
        .route(
            "/v1/file-previews/close",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-token");
                assert_eq!(headers["x-talos-computer"], "computer-a");
                assert_eq!(body["previewId"], "demo-preview-1");
                Json(json!({
                    "status": "success",
                    "data": { "closed": true }
                }))
            }),
        );

    let (client, server) = serve(router).await;

    let descriptor = client
        .prepare_file_preview(FilePreviewPrepareRequest {
            source: FilePreviewSource::File {
                file_id: "demo-file".into(),
                node_id: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(descriptor.preview_id, "demo-preview-1");
    assert_eq!(descriptor.entry_path, "report.txt");

    let range = client
        .read_file_preview_resource(
            &descriptor.preview_id,
            &descriptor.entry_path,
            Some(FilePreviewByteRange {
                start: 0,
                end: Some(15),
            }),
        )
        .await
        .unwrap();
    assert!(range.partial);
    assert_eq!(range.content_range.as_deref(), Some("bytes 0-15/38"));
    assert_eq!(range.data.as_ref(), &payload[..16]);

    let chunk = client
        .read_file_preview(FilePreviewReadRequest {
            preview_id: descriptor.preview_id.clone(),
            resource_path: descriptor.entry_path.clone(),
            offset: 16,
            limit: 22,
        })
        .await
        .unwrap();
    assert_eq!(chunk.offset, 16);
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(chunk.data_base64)
            .unwrap(),
        &payload[16..]
    );

    let closed = client
        .close_file_preview(FilePreviewCloseRequest {
            preview_id: descriptor.preview_id,
        })
        .await
        .unwrap();
    assert!(closed.closed);
    server.abort();
}

#[tokio::test]
async fn preview_prepare_rejects_cross_target_computer_without_fallback() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let router = Router::new().route(
        "/v1/file-previews",
        post(move || {
            let hits = hits_clone.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }),
    );
    let (client, server) = serve(router).await;

    let err = client
        .prepare_file_preview(FilePreviewPrepareRequest {
            source: FilePreviewSource::File {
                file_id: "demo-file".into(),
                node_id: Some("computer-b".into()),
            },
        })
        .await
        .expect_err("mismatched computer target must be rejected");
    assert!(err.is_code(ErrorCode::PermissionDenied));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    server.abort();
}

#[tokio::test]
async fn preview_validation_rejects_path_traversal_and_invalid_ranges() {
    let client = AppServerClient::connect_computer_http(
        "http://127.0.0.1:9",
        "synthetic-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();

    for (preview_id, resource_path, range) in [
        ("../escape", "report.txt", None),
        ("demo-preview-1", "../secret.txt", None),
        ("demo-preview-1", "/leading.txt", None),
        (
            "demo-preview-1",
            "report.txt",
            Some(FilePreviewByteRange {
                start: 10,
                end: Some(5),
            }),
        ),
    ] {
        let err = client
            .read_file_preview_resource(preview_id, resource_path, range)
            .await
            .expect_err("invalid preview parameters must be rejected");
        assert!(err.is_code(ErrorCode::InvalidRequest));
    }

    let err = client
        .close_file_preview(FilePreviewCloseRequest {
            preview_id: " ".into(),
        })
        .await
        .expect_err("empty preview id must be rejected");
    assert!(err.is_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn scoped_client_uses_the_central_registry_login_and_logout_routes() {
    use talos_sdk::{
        AuthLogoutRequest, CloudLoginStatusRequest, CloudLoginStatusResponse, ComputerListRequest,
    };

    let router = Router::new()
        .route(
            "/v1/computers",
            get(|headers: HeaderMap, RawQuery(query): RawQuery| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-token");
                assert!(!headers.contains_key("x-talos-computer"));
                assert_eq!(query.as_deref(), Some("limit=5"));
                Json(json!({"status":"success","data":{"data":[],"nextCursor":null,"total":0}}))
            }),
        )
        .route(
            "/v1/auth/login/status",
            get(|headers: HeaderMap, RawQuery(query): RawQuery| async move {
                assert!(!headers.contains_key("x-talos-computer"));
                assert!(!headers.contains_key("authorization"));
                assert_eq!(query.as_deref(), Some("login_id=login%2F1"));
                Json(json!({"status":"success","data":{"status":"pending","interval_ms":1000}}))
            }),
        )
        .route(
            "/v1/auth/logout",
            post(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-token");
                assert!(!headers.contains_key("x-talos-computer"));
                Json(json!({"status":"success","data":{"success":true}}))
            }),
        );
    let (mut client, server) = serve(router).await;
    let callback = client
        .mcp_oauth_callback_url(
            "state&key",
            talos_sdk::McpOAuthCallback::AuthorizationCode("a+b"),
            Some("https://issuer.example"),
        )
        .unwrap();
    assert_eq!(callback.path(), "/v1/mcp/oauth/callback");
    assert_eq!(
        callback.query(),
        Some("state=state%26key&code=a%2Bb&iss=https%3A%2F%2Fissuer.example")
    );
    let computers = client
        .list_computers(ComputerListRequest {
            limit: Some(5),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(computers.total, 0);
    let login = client
        .cloud_login_status(CloudLoginStatusRequest {
            login_id: "login/1".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        login,
        CloudLoginStatusResponse::Pending { interval_ms: 1000 }
    );
    assert!(
        client
            .auth_logout(AuthLogoutRequest {})
            .await
            .unwrap()
            .success
    );
    server.abort();
}

#[tokio::test]
async fn llm_settings_round_trip_through_the_selected_computer() {
    use talos_sdk::{ConfigResponse, LlmConfig, ModelReadiness};
    fn response(headers: HeaderMap, query: RawQuery, config: LlmConfig) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer synthetic-token");
        assert_eq!(headers["x-talos-computer"], "computer-a");
        assert_eq!(query.0.as_deref(), Some("nodeId=computer-a"));
        let data = ConfigResponse::Llm {
            model_readiness: ModelReadiness {
                ready: true,
                provider: config.provider.clone(),
                model: config.model.clone(),
                issues: vec![],
            },
            config: Box::new(config),
            provider_keys: Default::default(),
            provider_capabilities: Default::default(),
        };
        Json(json!({"status":"success", "data":data}))
    }
    let router = Router::new().route(
        "/v1/llm",
        get(|headers, query| async move { response(headers, query, LlmConfig::default()) }).put(
            |headers, query, Json(config): Json<LlmConfig>| async move {
                response(headers, query, config)
            },
        ),
    );
    let (client, server) = serve(router).await;
    let ConfigResponse::Llm { mut config, .. } = client.get_llm().await.unwrap() else {
        panic!("expected LLM settings")
    };
    config.model = "updated-model".into();
    let ConfigResponse::Llm { config: saved, .. } = client.update_llm(&config).await.unwrap()
    else {
        panic!("expected updated settings")
    };
    assert_eq!(saved, config);
    server.abort();
}

#[tokio::test]
async fn desktop_grant_opens_a_credential_free_upgrade_then_exchanges_binary_media() {
    use axum::extract::ws::{Message, WebSocketUpgrade};
    use talos_sdk::{BrowserInputMode, DesktopOpenRequest, LOCAL_COMPUTER_ID};

    async fn open(headers: HeaderMap, Json(params): Json<DesktopOpenRequest>) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer synthetic-token");
        assert_eq!(params.node_id, "computer-a");
        Json(json!({"status": "success", "data": {
            "ticket": "media-grant",
            "streamId": "stream/1",
            "viewerId": "viewer",
            "generation": "generation",
            "inputMode": "readOnly",
            "expiresAt": 1893456000
        }}))
    }

    async fn upgrade(
        headers: HeaderMap,
        RawQuery(query): RawQuery,
        ws: WebSocketUpgrade,
    ) -> axum::response::Response {
        assert_eq!(query.as_deref(), Some("streamId=stream%2F1"));
        assert_eq!(
            headers["origin"],
            format!("http://{}", headers["host"].to_str().unwrap())
        );
        assert!(!headers.contains_key("authorization"));
        assert!(!headers.contains_key("x-talos-computer"));
        ws.on_upgrade(|mut socket| async move {
            let Message::Text(admission) = socket.recv().await.unwrap().unwrap() else {
                panic!("expected admission")
            };
            assert_eq!(
                serde_json::from_str::<Value>(&admission).unwrap(),
                json!({"ticket":"media-grant","accessToken":"synthetic-token"})
            );
            for size in [65536, 3] {
                let Message::Binary(frame) = socket.recv().await.unwrap().unwrap() else {
                    panic!("expected media")
                };
                assert_eq!(frame, vec![42; size]);
            }
            socket.send(Message::Binary(vec![1, 2, 3])).await.unwrap();
        })
    }

    let router = Router::new()
        .route("/v1/desktop/open", post(open))
        .route("/v1/desktop/stream", get(upgrade));
    let (mut client, server) = serve(router).await;
    let grant = client
        .open_desktop(DesktopOpenRequest {
            node_id: LOCAL_COMPUTER_ID.into(),
            target_id: "managed".into(),
            viewer_id: "viewer".into(),
            generation: "generation".into(),
            input_mode: BrowserInputMode::ReadOnly,
            controller_id: None,
            input_epoch: None,
        })
        .await
        .unwrap();
    let mut stream = client.connect_desktop(&grant).await.unwrap();
    stream.send(vec![42; 65539].into()).await.unwrap();
    assert_eq!(stream.recv().await.unwrap().unwrap().as_ref(), &[1, 2, 3]);
    stream.close().await.unwrap();
    server.abort();
}
