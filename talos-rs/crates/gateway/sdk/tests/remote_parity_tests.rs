use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::Path;
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use serde_json::{json, Value};
use talos_sdk::{
    AppServerClient, ErrorCode, FilePreviewByteRange, FilePreviewCloseRequest,
    FilePreviewPrepareRequest, FilePreviewReadRequest, FilePreviewSource, ServerCapabilities,
};

#[tokio::test]
async fn server_capabilities_reads_unscoped_discovery_endpoint() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route(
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
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let client = AppServerClient::connect_computer_http(
        &origin,
        "synthetic-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();
    let caps = client.server_capabilities().await.unwrap();
    assert_eq!(
        caps,
        ServerCapabilities {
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());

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

    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = AppServerClient::connect_computer_http(
        &origin,
        "synthetic-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();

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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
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
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let client = AppServerClient::connect_computer_http(
        &origin,
        "synthetic-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();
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
