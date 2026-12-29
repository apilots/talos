use super::*;
use crate::server::errors::ApiError;
use axum::http::header::CONTENT_TYPE;
use talos_error::ErrorCode;
use talos_types::{FileDeleteResponse, FileListResponse, FileReadResponse, FileUploadResponse};

fn file_router(state: Arc<HttpApiState>) -> Router {
    test_router(state.clone()).layer(axum::middleware::from_fn_with_state(
        state,
        crate::server::file_preview::resource_delivery,
    ))
}

#[tokio::test]
async fn file_upload_never_falls_back_to_local_for_a_selected_machine() {
    let app =
        file_router(test_state(false).await).layer(axum::Extension(crate::SelectedComputer {
            computer_id: "unknown-computer".into(),
            requested_alias: Some("talo".into()),
        }));
    let response = app
        .oneshot(multipart_request(upload_metadata(), b"data", false))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn file_routes_share_one_metadata_lifecycle() {
    let state = test_state(false).await;
    let app = file_router(state.clone());
    let response = app
        .clone()
        .oneshot(multipart_request(
            serde_json::json!({
                "filename": "diagram.png",
                "scope": { "type": "personal" },
                "tags": ["image", "diagram"],
                "metadata": { "source": "upload" }
            }),
            b"\x89PNG\r\n\x1a\n",
            false,
        ))
        .await
        .expect("upload request should complete");
    assert_eq!(response.status(), StatusCode::OK);
    let uploaded: FileUploadResponse = response_success_json(response).await;
    assert_eq!(uploaded.file.original_filename, "diagram.png");
    assert_eq!(uploaded.file.tags, vec!["diagram", "image"]);

    let response = get_response(
        app.clone(),
        "/v1/files?scope=personal&tag=diagram&tag=image&limit=10",
    )
    .await;
    let listed: FileListResponse = response_success_json(response).await;
    assert_eq!(listed.data, vec![uploaded.file.clone()]);

    let file_url = format!("/v1/files/{}", uploaded.file.file_id);
    let response = get_response(app.clone(), &file_url).await;
    let read: FileReadResponse = response_success_json(response).await;
    assert_eq!(read.file, uploaded.file);
    let range = get_response(app.clone(), &format!("{file_url}/content?offset=1&limit=3")).await;
    assert_eq!(range.status(), StatusCode::BAD_REQUEST);
    let response = get_response(app.clone(), &format!("{file_url}/content")).await;
    let content: talos_types::FileContentResponse = response_success_json(response).await;
    assert_eq!(content.file, uploaded.file);
    assert_eq!(content.data_base64, "iVBORw0KGgo=");
    let request = talos_types::FileReadRequest {
        file_id: uploaded.file.file_id.clone(),
    };
    let native = state
        .gateway
        .download_file(&test_actor().0, request.clone())
        .await
        .unwrap();
    assert_eq!(native.file, uploaded.file);
    assert_eq!(native.bytes.as_ref(), b"\x89PNG\r\n\x1a\n");
    let denied = state
        .gateway
        .download_file(&talos_service::Actor::regular("other"), request)
        .await;
    assert!(matches!(denied, Err(error) if error.is_code(ErrorCode::ResourceNotFound)));

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(&file_url)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"tags":[],"metadata":{"source":"updated"}}"#))
                .expect("update request should build"),
        )
        .await
        .expect("update request should complete");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(&file_url)
                .body(Body::empty())
                .expect("delete request should build"),
        )
        .await
        .expect("delete request should complete");
    let deleted: FileDeleteResponse = response_success_json(response).await;
    assert_eq!(deleted.file_id, uploaded.file.file_id);

    let response = get_response(app, &file_url).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn file_upload_rejects_transport_overflow_and_extra_parts() {
    let mut config = test_config();
    config.storage.files.limits.max_upload_bytes = 8;
    let app = file_router(test_state_with_config(config, false).await);

    let overflow = app
        .clone()
        .oneshot(multipart_request(
            upload_metadata(),
            b"\x89PNG\r\n\x1a\nX",
            false,
        ))
        .await
        .expect("overflow request should complete");
    assert_eq!(overflow.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let overflow_body: Value = response_json(overflow).await;
    assert_eq!(overflow_body["status"], "error");
    assert_eq!(overflow_body["error"]["code"], "uploadTooLarge");

    let extra = app
        .clone()
        .oneshot(multipart_request(
            upload_metadata(),
            b"\x89PNG\r\n\x1a\n",
            true,
        ))
        .await
        .expect("extra part request should complete");
    assert_eq!(extra.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json::<Value>(extra).await,
        serde_json::json!({
            "status": "error", "error": {
                "code": "invalidRequest",
                "message": "file upload accepts exactly one metadata part and one file part",
                "localization": null
            }
        })
    );

    let listed = get_response(app, "/v1/files").await;
    let listed: FileListResponse = response_success_json(listed).await;
    assert!(listed.data.is_empty());
}

#[tokio::test]
async fn file_upload_rejects_metadata_over_transport_limit() {
    let metadata = serde_json::json!({
        "filename": "diagram.png",
        "scope": { "type": "personal" },
        "tags": [],
        "metadata": { "payload": "x".repeat(64 * 1024) }
    });
    let response = file_router(test_state(false).await)
        .oneshot(multipart_request(metadata, b"\x89PNG\r\n\x1a\n", false))
        .await
        .expect("oversized metadata request should complete");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn file_list_query_rejects_project_id_without_project_scope() {
    let response = get_response(
        file_router(test_state(false).await),
        "/v1/files?scope=personal&projectId=project-1",
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn app_server_file_methods_use_the_same_file_service() {
    use talos_app_protocol::requests::FileUploadParams;
    use talos_types::{
        FileDeleteRequest, FileReadRequest, FileScope, FileUpdateRequest, FileUploadRequest,
    };

    let state = test_state(false).await;
    let actor = talos_service::Actor::regular("static-token");
    let call = |params| rpc_body(&state, &actor, params);
    let upload = FileUploadParams {
        request: FileUploadRequest {
            filename: "diagram.png".into(),
            scope: FileScope::Personal,
            tags: vec!["diagram".into()],
            metadata: Default::default(),
        },
        data_base64: "iVBORw0KGgo=".into(),
    };
    let uploaded: FileUploadResponse =
        serde_json::from_value(call(rpc_test_params!(upload_file, upload)).await).unwrap();
    let listed: FileListResponse =
        serde_json::from_value(call(rpc_test_params!(list_files, Default::default())).await)
            .unwrap();
    assert_eq!(listed.data, vec![uploaded.file.clone()]);
    let file_id = uploaded.file.file_id.clone();
    let read: FileReadResponse = serde_json::from_value(
        call(rpc_test_params!(
            read_file,
            FileReadRequest {
                file_id: file_id.clone()
            }
        ))
        .await,
    )
    .unwrap();
    assert_eq!(read.file, uploaded.file);
    let update = FileUpdateRequest {
        file_id: file_id.clone(),
        tags: Some(Vec::new()),
        metadata: None,
    };
    call(rpc_test_params!(update_file, update)).await;
    let deleted: FileDeleteResponse = serde_json::from_value(
        call(rpc_test_params!(delete_file, FileDeleteRequest { file_id })).await,
    )
    .unwrap();
    assert_eq!(deleted.file_id, uploaded.file.file_id);
}

#[test]
fn file_error_codes_preserve_http_status() {
    for (code, status) in [
        (ErrorCode::UploadTooLarge, StatusCode::PAYLOAD_TOO_LARGE),
        (
            ErrorCode::AttachmentLimitExceeded,
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            ErrorCode::UnsupportedMediaType,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (ErrorCode::UnsupportedAttachment, StatusCode::BAD_REQUEST),
    ] {
        let response =
            ApiError::from_talos_error(TalosError::new(code, "file rejected")).into_response();
        assert_eq!(response.status(), status);
    }
}

fn upload_metadata() -> Value {
    serde_json::json!({
        "filename": "diagram.png",
        "scope": { "type": "personal" },
        "tags": [],
        "metadata": {}
    })
}

fn multipart_request(metadata: Value, file: &[u8], include_extra_part: bool) -> Request<Body> {
    const BOUNDARY: &str = "talos-file-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"metadata\"\r\n");
    body.extend_from_slice(b"Content-Type: application/json\r\n\r\n");
    body.extend_from_slice(metadata.to_string().as_bytes());
    body.extend_from_slice(format!("\r\n--{BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"ignored.bin\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
    body.extend_from_slice(file);
    if include_extra_part {
        body.extend_from_slice(format!("\r\n--{BOUNDARY}\r\n").as_bytes());
        body.extend_from_slice(b"Content-Disposition: form-data; name=\"extra\"\r\n\r\nnope");
    }
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());

    Request::builder()
        .method("POST")
        .uri("/v1/files")
        .header(
            CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .expect("multipart request should build")
}

#[tokio::test]
async fn preview_routes_deliver_browser_ranges_without_account_credentials_on_the_resource_origin()
{
    let app = file_router(test_state(false).await);
    let uploaded: FileUploadResponse = response_success_json(app.clone().oneshot(multipart_request(serde_json::json!({ "filename": "diagram.png", "scope": { "type": "personal" }, "tags": [], "metadata": {} }), b"\x89PNG\r\n\x1a\n", false)).await.unwrap()).await;
    let response = app.clone().oneshot(Request::builder().method("POST").uri("/v1/file-previews").header(CONTENT_TYPE, "application/json").body(Body::from(serde_json::json!({ "source": { "kind": "file", "fileId": uploaded.file.file_id } }).to_string())).unwrap()).await.unwrap();
    let prepared: talos_types::FilePreviewDescriptor = response_success_json(response).await;
    let uri = format!(
        "/v1/file-previews/resources/{}/{}",
        prepared.preview_id, prepared.entry_path
    );
    let range = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&uri)
                .header("range", "bytes=1-3")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(range.headers()["content-range"], "bytes 1-3/8");
    assert_eq!(
        range.headers()["content-security-policy"],
        "sandbox allow-scripts allow-forms"
    );
    assert_eq!(
        axum::body::to_bytes(range.into_body(), 16)
            .await
            .unwrap()
            .as_ref(),
        b"PNG"
    );
    let head = app
        .clone()
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri(&uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(head.headers()["content-length"], "8");
    assert!(axum::body::to_bytes(head.into_body(), 16)
        .await
        .unwrap()
        .is_empty());
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/file-previews/close")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "previewId": prepared.preview_id }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

fn private_server(state: &HttpApiState) -> HttpServer {
    HttpServer::new(
        state.gateway.clone(),
        state.app.clone(),
        state.event_service.clone(),
        state.auth_service.clone(),
        test_config(),
        "127.0.0.1",
        0,
    )
}

#[tokio::test]
async fn private_server_worktree_requires_the_issuing_listener_and_no_routing_override() {
    let state = state_with_events(vec![events::turn_started("turn-status")]).await;
    let server = private_server(&state);
    let token = crate::SystemToken::generate().unwrap();
    let app = server.local_server_router("test-host", token.clone());
    let route = "/v1/git/worktree/manage";
    let request = |path: &str| {
        let params = serde_json::json!({"action":"status","sessionId":"mock-session"});
        let body = if path == route {
            params
        } else {
            serde_json::json!({"method":"git/worktree/manage","params":params})
        };
        Request::builder()
            .method("POST")
            .uri(path)
            .header(CONTENT_TYPE, "application/json")
            .header("authorization", format!("Bearer {}", token.expose_secret()))
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    for router in [
        server.router(),
        server.local_router(),
        server.local_server_router("test-host", crate::SystemToken::generate().unwrap()),
    ] {
        let response = router.oneshot(request(route)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    for header in ["x-talos-computer", "x-talos-source-peer"] {
        let mut req = request(route);
        req.headers_mut().insert(header, "remote".parse().unwrap());
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let response = app
        .clone()
        .oneshot(request("/v1/app/request"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    for invalid in [
        serde_json::json!({"action":"remove", "sessionId":"mock-session"}),
        serde_json::json!({"action":"status", "sessionId":"mock-session", "computerId":"remote"}),
    ] {
        let mut req = request(route);
        *req.body_mut() = Body::from(invalid.to_string());
        let response = app.clone().oneshot(req).await.unwrap();
        assert!(response.status().is_client_error());
    }
    let response = app.oneshot(request(route)).await.unwrap();
    let result: talos_types::GitWorktreeResponse = response_success_json(response).await;
    assert!(result.checkout.is_none());
}

#[tokio::test]
async fn private_server_publication_is_immediately_readable_by_the_session_owner() {
    let state = state_with_events(vec![events::turn_started("turn-publish")]).await;
    let server = private_server(&state);
    let mut image = b"\x89PNG\r\n\x1a\n".to_vec();
    image.resize(2 * 1024 * 1024 + 1, 0);
    let submit = async || {
        let token = crate::SystemToken::generate().unwrap();
        let app = server.local_server_router("test-host", token.clone());
        let mut req = multipart_request(
            serde_json::json!({
                "target": {"kind": "talos", "sessionId": "mock-session"},
                "filename": "chart.png",
                "clientRequestId": "job-1"
            }),
            &image,
            false,
        );
        *req.uri_mut() = "/v1/artifacts".parse().unwrap();
        req.headers_mut().insert(
            "authorization",
            format!("Bearer {}", token.expose_secret()).parse().unwrap(),
        );
        let response = app.oneshot(req).await.unwrap();
        response_success_json::<talos_types::ArtifactPublishResponse>(response).await
    };
    let saved = submit().await;
    // A new private listener credential still represents the same issuing Server.
    assert_eq!(submit().await, saved);
    let user = file_router(state);
    let response = get_response(user.clone(), "/v1/artifacts?sessionId=mock-session").await;
    let page: talos_types::ArtifactListResponse = response_success_json(response).await;
    assert_eq!(page.data.len(), 1);
    assert_eq!(page.data[0].artifact_id, saved.artifact_id);
    let response = get_response(user, &format!("/v1/files/{}/content", saved.file_id)).await;
    let file: talos_types::FileContentResponse = response_success_json(response).await;
    assert_eq!(file.file.size_bytes, image.len() as u64);
}
