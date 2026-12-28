use super::*;
use crate::GatewayClient;

#[test]
fn discovery_requires_a_live_unambiguous_host_in_this_profile() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    assert!(discover(home, None).is_err());
    assert!(!directory(home).exists());
    let first = LocalGatewayRegistration::publish(home, 9011, "one".into(), false).unwrap();
    assert_eq!(discover(home, None).unwrap().port, 9011);
    let orphan = directory(home).join("orphan.json");
    std::fs::copy(&first.path, &orphan).unwrap();
    let lock = first.path.with_extension("lock");
    let mut permissions = lock.metadata().unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&lock, permissions).unwrap();
    assert_eq!(discover(home, None).unwrap().port, 9011);
    assert!(!orphan.with_extension("lock").exists());
    let second = LocalGatewayRegistration::publish(home, 9012, "two".into(), true).unwrap();
    assert!(discover(home, None).is_err());
    let selected = "https://127.0.0.1:9012";
    assert!(discover(home, Some(selected)).unwrap().server);
    for invalid in [
        "",
        "https://example.org:9011",
        "https://127.0.0.1:9012/path",
        "http://127.0.0.1:9011",
        "https://user@127.0.0.1:9011",
    ] {
        assert!(discover(home, Some(invalid)).is_err());
    }
    drop(second);
    assert!(discover(home, Some(selected)).is_err());
    // Simulate an unclean exit without retaining an OS lease.
    let stale = directory(home).join("stale.json");
    std::fs::copy(&first.path, &stale).unwrap();
    std::fs::write(stale.with_extension("lock"), "").unwrap();
    drop(first);
    assert!(discover(home, None).is_err());
}

#[tokio::test]
async fn explicit_gateway_scopes_only_requests_with_an_explicit_remote_target() {
    use axum::{routing::post, Json, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/v1/app/request",
        post(
            |headers: axum::http::HeaderMap, Json(body): Json<serde_json::Value>| async move {
                assert_eq!(headers["authorization"], "Bearer fixture");
                if body["method"] == "builtinJob/list" {
                    assert_eq!(headers["x-talos-computer"], "remote-a");
                    assert_eq!(body["params"]["computerId"], "remote-a");
                    return Json(serde_json::json!({"status":"success","data":{"data":[]}}));
                }
                assert!(!headers.contains_key("x-talos-computer"));
                assert_eq!(
                    body,
                    serde_json::json!({"method":"session/count","params":{}})
                );
                Json(serde_json::json!({"status":"success","data":{"count":7}}))
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let config = GatewayClientConfig::explicit(&origin, String::from("fixture").into()).unwrap();
    let mut client = connect_gateway(config).await.unwrap();
    assert_eq!(
        client
            .count_sessions(Default::default())
            .await
            .unwrap()
            .count,
        7
    );
    client
        .list_builtin_jobs(talos_types::BuiltinJobListRequest {
            computer_id: "remote-a".into(),
        })
        .await
        .unwrap();
    // The previous selection must not stick to the client.
    client.count_sessions(Default::default()).await.unwrap();
    client.shutdown().await.unwrap();
    assert!(!server.is_finished());
    server.abort();
}

#[tokio::test]
async fn credentials_cannot_cross_configuration_modes() {
    let token = GatewayToken::from("hidden".to_owned());
    assert_eq!(format!("{token:?}"), "[REDACTED]");
    assert!(connect_gateway(GatewayClientConfig {
        gateway: None,
        token: Some(token)
    })
    .await
    .is_err());
    assert!(connect_gateway(GatewayClientConfig {
        gateway: Some("https://example.org".parse().unwrap()),
        token: None
    })
    .await
    .is_err());
    for uri in [
        "http://example.org",
        "https://user@host",
        "https://host/path",
        "https://host/path/..",
        "https://host:0",
        "https://@host",
        "https://host?query",
        "https://host#fragment",
    ] {
        assert!(GatewayClientConfig::explicit(uri, "token".to_owned().into()).is_err());
    }
}

#[tokio::test]
async fn explicit_gateway_publishes_lists_and_downloads_artifacts_over_http() {
    use axum::{
        extract::{Path as AxumPath, RawQuery},
        http::{header, HeaderMap, StatusCode},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let publish_attempts = Arc::new(AtomicUsize::new(0));
    let attempts_for_handler = publish_attempts.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());

    let router = Router::new()
        .route(
            "/v1/user",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer fixture");
                Json(talos_types::ApiResponse::success(talos_types::UserCurrentResponse {
                    user: talos_auth::UserDto {
                        user_id: "user-1".into(), username: "alice".into(), email: None,
                        role: Default::default(), r#type: Default::default(),
                        disabled: false, created_at: 1, updated_at: 1,
                    },
                }))
            }),
        )
        .route(
            "/v1/artifacts",
            post(move |headers: HeaderMap, body: bytes::Bytes| {
                let attempts = attempts_for_handler.clone();
                async move {
                    assert_eq!(headers["authorization"], "Bearer fixture");
                    assert_eq!(headers["x-talos-file-transfer"], "true");
                    let content_type = headers[header::CONTENT_TYPE].to_str().unwrap();
                    assert!(content_type.starts_with("multipart/form-data; boundary="));
                    let body_text = String::from_utf8_lossy(&body);
                    assert!(body_text.contains("name=\"metadata\""));
                    assert!(body_text.contains("\"clientRequestId\":\"req-1\""));
                    assert!(body_text.contains("name=\"file\"; filename=\"report.pdf\""));
                    assert!(body_text.contains("%PDF-1.7"));
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(serde_json::json!({
                                "status": "error",
                                "error": { "code": "unauthenticated", "message": "bootstrap" }
                            })),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({
                        "status": "success",
                        "data": {
                            "status": "published",
                            "clientRequestId": "req-1",
                            "sessionId": "s7",
                            "artifactId": "art-1",
                            "revision": 1,
                            "fileId": "file-9"
                        }
                    }))
                    .into_response()
                }
            })
            .get(|headers: HeaderMap, RawQuery(query): RawQuery| async move {
                assert_eq!(headers["authorization"], "Bearer fixture");
                assert_eq!(
                    query.as_deref(),
                    Some("fileId=file-9&sessionId=s7&withoutProject=true&cursor=c1&limit=10")
                );
                Json(serde_json::json!({
                    "status": "success",
                    "data": {
                        "data": [],
                        "nextCursor": "c2"
                    }
                }))
            }),
        )
        .route(
            "/v1/files/:file_id/content",
            get(
                |headers: HeaderMap, AxumPath(file_id): AxumPath<String>| async move {
                    assert_eq!(headers["authorization"], "Bearer fixture");
                    assert_eq!(headers["x-talos-file-transfer"], "true");
                    assert_eq!(file_id, "file-9");
                    Json(serde_json::json!({"status":"success","data":{
                         "file":{"fileId":"file-9","scope":{"type":"personal"},"originalFilename":"report.pdf","mimeType":"application/pdf","sizeBytes":9,"tags":[],"metadata":{},"createdAt":1,"updatedAt":1},
                         "dataBase64":"JVBERi0xLjcK"
                    }}))
                },
            ),
        );

    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let config = GatewayClientConfig::explicit(&origin, String::from("fixture").into()).unwrap();
    let mut client = connect_gateway(config).await.unwrap();

    let published = client
        .publish_artifact(
            talos_types::ArtifactPublishRequest {
                target: talos_types::ArtifactTarget::Talos {
                    session_id: "s7".into(),
                },
                client_request_id: "req-1".into(),
                filename: "report.pdf".into(),
                title: Some("Quarterly report".into()),
                delivery_group: Some("q4".into()),
            },
            bytes::Bytes::from_static(b"%PDF-1.7\n"),
        )
        .await
        .unwrap();
    assert_eq!(publish_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(published.artifact_id, "art-1");
    assert_eq!(published.file_id, "file-9");
    assert_eq!(published.revision, 1);

    let listed = client
        .list_artifacts(talos_types::ArtifactListRequest {
            file_id: Some("file-9".into()),
            session_id: Some("s7".into()),
            project_id: None,
            without_project: true,
            cursor: Some("c1".into()),
            limit: Some(10),
        })
        .await
        .unwrap();
    assert_eq!(listed.next_cursor.as_deref(), Some("c2"));

    let downloaded = client
        .read_file_content(talos_types::FileReadRequest {
            file_id: "file-9".into(),
        })
        .await
        .unwrap();
    assert_eq!(downloaded.data.as_ref(), b"%PDF-1.7\n");
    assert_eq!(downloaded.file.original_filename, "report.pdf");
    assert_eq!(downloaded.file.mime_type, "application/pdf");

    client.shutdown().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn local_system_client_only_publishes_artifacts_and_manages_worktrees() {
    use axum::{http::HeaderMap, routing::post, Json, Router};

    let token = validate_system_token(std::ffi::OsString::from("talos_sys_secret123")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/v1/artifacts",
        post(|headers: HeaderMap, body: bytes::Bytes| async move {
            assert_eq!(headers["authorization"], "Bearer talos_sys_secret123");
            assert!(!headers.contains_key("x-talos-computer"));
            let body_text = String::from_utf8_lossy(&body);
            assert!(body_text.contains("\"clientRequestId\":\"req-sys\""));
            Json(serde_json::json!({
                "status": "success",
                "data": {
                    "status": "published",
                    "clientRequestId": "req-sys",
                    "sessionId": "s7",
                    "artifactId": "art-sys",
                    "revision": 1,
                    "fileId": "file-sys"
                }
            }))
        }),
    );
    let router = router.route(
        "/v1/git/worktree/manage",
        post(
            |headers: HeaderMap, Json(body): Json<serde_json::Value>| async move {
                assert_eq!(headers["authorization"], "Bearer talos_sys_secret123");
                assert!(!headers.contains_key("x-talos-computer"));
                assert_eq!(
                    body,
                    serde_json::json!({"action":"status","sessionId":"s7"})
                );
                Json(serde_json::json!({"status":"success","data":{
                    "checkout":"/repo/B","unavailable":false,"worktrees":[]
                }}))
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut client = AppServerClient::connect_http(
        &origin,
        token,
        None,
        None,
        crate::app_server::HttpAuthMode::LocalSystem,
    )
    .unwrap();
    let published = client
        .publish_artifact(
            talos_types::ArtifactPublishRequest {
                target: talos_types::ArtifactTarget::Acp {
                    native_session_id: "native-7".into(),
                    provider_id: Some("codex".into()),
                },
                client_request_id: "req-sys".into(),
                filename: "chart.png".into(),
                title: None,
                delivery_group: None,
            },
            bytes::Bytes::from_static(b"\x89PNG\r\n\x1a\n"),
        )
        .await
        .unwrap();
    assert_eq!(published.artifact_id, "art-sys");
    let status = client
        .manage_git_worktree(talos_types::GitWorktreeRequest::Status {
            session_id: "s7".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        status.checkout.as_deref(),
        Some(std::path::Path::new("/repo/B"))
    );
    assert!(client
        .local_computer()
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    client.shutdown().await.unwrap();
    server.abort();
}
