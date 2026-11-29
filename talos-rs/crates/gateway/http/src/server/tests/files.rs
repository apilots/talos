use super::*;
use crate::server::errors::ApiError;
use crate::server::files::{
    delete_file_handler, list_files_handler, read_file_content_handler, read_file_handler,
    update_file_handler, upload_file_handler,
};
use axum::extract::DefaultBodyLimit;
use axum::http::header::CONTENT_TYPE;
use talos_error::ErrorCode;
use talos_types::{FileDeleteResponse, FileListResponse, FileReadResponse, FileUploadResponse};

fn file_router(state: Arc<HttpApiState>) -> Router {
    Router::new()
        .route("/v1/files/:file_id/content", get(read_file_content_handler))
        .route(
            "/v1/files",
            get(list_files_handler)
                .post(upload_file_handler)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/v1/files/:file_id",
            get(read_file_handler)
                .patch(update_file_handler)
                .delete(delete_file_handler),
        )
        .route(
            "/v1/file-previews",
            axum::routing::post(crate::server::file_preview::prepare),
        )
        .route(
            "/v1/file-previews/close",
            axum::routing::post(crate::server::file_preview::close),
        )
        .layer(axum::Extension(test_auth()))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::server::file_preview::resource_delivery,
        ))
        .with_state(state)
}

#[tokio::test]
async fn file_routes_share_one_metadata_lifecycle() {
    let app = file_router(test_state(false).await);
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

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/files?scope=personal&tag=diagram&tag=image&limit=10")
                .body(Body::empty())
                .expect("list request should build"),
        )
        .await
        .expect("list request should complete");
    let listed: FileListResponse = response_success_json(response).await;
    assert_eq!(listed.data, vec![uploaded.file.clone()]);

    let file_url = format!("/v1/files/{}", uploaded.file.file_id);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&file_url)
                .body(Body::empty())
                .expect("read request should build"),
        )
        .await
        .expect("read request should complete");
    let read: FileReadResponse = response_success_json(response).await;
    assert_eq!(read.file, uploaded.file);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{file_url}/content"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let content: talos_types::FileContentResponse = response_success_json(response).await;
    assert_eq!(content.file, uploaded.file);
    assert_eq!(content.data_base64, "iVBORw0KGgo=");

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

    let response = app
        .oneshot(
            Request::builder()
                .uri(&file_url)
                .body(Body::empty())
                .expect("read request should build"),
        )
        .await
        .expect("read request should complete");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn file_upload_rejects_transport_overflow_and_extra_parts() {
    let mut config = test_config();
    config.management.storage.files.limits.max_upload_bytes = 8;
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

    let listed = app
        .oneshot(
            Request::builder()
                .uri("/v1/files")
                .body(Body::empty())
                .expect("list request should build"),
        )
        .await
        .expect("list request should complete");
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
    let response = file_router(test_state(false).await)
        .oneshot(
            Request::builder()
                .uri("/v1/files?scope=personal&projectId=project-1")
                .body(Body::empty())
                .expect("list request should build"),
        )
        .await
        .expect("list request should complete");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn app_server_file_methods_use_the_same_file_service() {
    use talos_app_protocol::requests::{
        ClientMethod, ClientRequest, ClientRequestParams, FileUploadParams,
    };
    use talos_app_server::{AppServerApplication, TalosApplicationAdapter};
    use talos_types::{
        FileDeleteRequest, FileListRequest, FileReadRequest, FileScope, FileUpdateRequest,
        FileUploadRequest,
    };

    let state = test_state(false).await;
    let adapter = TalosApplicationAdapter::new(state.app.clone(), 32);
    let actor = talos_service::Actor::regular("static-token");
    let uploaded = adapter
        .dispatch(
            &actor,
            ClientRequest {
                computer_id: None,
                method: ClientMethod::FileUpload,
                params: ClientRequestParams::FileUpload(FileUploadParams {
                    request: FileUploadRequest {
                        filename: "diagram.png".to_string(),
                        scope: FileScope::Personal,
                        tags: vec!["diagram".to_string()],
                        metadata: Default::default(),
                    },
                    data_base64: "iVBORw0KGgo=".to_string(),
                }),
            },
        )
        .await
        .expect("app-server upload should succeed");
    let uploaded: FileUploadResponse =
        serde_json::from_value(uploaded.body).expect("upload response should decode");

    let listed = adapter
        .dispatch(
            &actor,
            ClientRequest {
                computer_id: None,
                method: ClientMethod::FileList,
                params: ClientRequestParams::FileList(FileListRequest::default()),
            },
        )
        .await
        .expect("app-server list should succeed");
    let listed: FileListResponse =
        serde_json::from_value(listed.body).expect("list response should decode");
    assert_eq!(listed.data, vec![uploaded.file.clone()]);

    adapter
        .dispatch(
            &actor,
            ClientRequest {
                computer_id: None,
                method: ClientMethod::FileRead,
                params: ClientRequestParams::FileRead(FileReadRequest {
                    file_id: uploaded.file.file_id.clone(),
                }),
            },
        )
        .await
        .expect("app-server read should succeed");
    adapter
        .dispatch(
            &actor,
            ClientRequest {
                computer_id: None,
                method: ClientMethod::FileUpdate,
                params: ClientRequestParams::FileUpdate(FileUpdateRequest {
                    file_id: uploaded.file.file_id.clone(),
                    tags: Some(Vec::new()),
                    metadata: None,
                }),
            },
        )
        .await
        .expect("app-server update should succeed");
    let deleted = adapter
        .dispatch(
            &actor,
            ClientRequest {
                computer_id: None,
                method: ClientMethod::FileDelete,
                params: ClientRequestParams::FileDelete(FileDeleteRequest {
                    file_id: uploaded.file.file_id.clone(),
                }),
            },
        )
        .await
        .expect("app-server delete should succeed");
    let deleted: FileDeleteResponse =
        serde_json::from_value(deleted.body).expect("delete response should decode");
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

async fn response_json<T: serde::de::DeserializeOwned>(response: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should be readable");
    serde_json::from_slice(&bytes).expect("response body should be valid JSON")
}

async fn response_success_json<T: serde::de::DeserializeOwned>(
    response: axum::response::Response,
) -> T {
    let envelope: talos_types::ApiResponse<T> = response_json(response).await;
    expect_success(envelope)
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
