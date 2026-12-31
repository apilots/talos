use base64::Engine;
use bytes::Bytes;
use talos_app_protocol::requests::{ArtifactPublishParams, FileUploadParams};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{ArtifactPublishRequest, FileUploadRequest};

pub(super) fn file_upload_params(request: FileUploadRequest, data: Bytes) -> FileUploadParams {
    FileUploadParams {
        request,
        data_base64: base64::engine::general_purpose::STANDARD.encode(data),
    }
}

pub(super) fn artifact_publish_params(
    request: ArtifactPublishRequest,
    data: Bytes,
) -> ArtifactPublishParams {
    ArtifactPublishParams {
        request,
        data_base64: base64::engine::general_purpose::STANDARD.encode(data),
    }
}

/// Encodes `POST /v1/artifacts` as a two-part `multipart/form-data` body (`metadata` + `file`).
pub(super) fn encode_multipart_artifact(
    request: &ArtifactPublishRequest,
    data: &Bytes,
) -> TalosResult<(String, Bytes)> {
    encode_multipart(request, data, &request.filename)
}

pub(super) fn encode_multipart(
    request: &impl serde::Serialize,
    data: &Bytes,
    filename: &str,
) -> TalosResult<(String, Bytes)> {
    let metadata = serde_json::to_vec(request).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Failed to serialize upload metadata.",
            error,
        )
    })?;
    let boundary = format!("talos-boundary-{}", uuid::Uuid::new_v4().simple());
    let safe_filename: String = filename
        .chars()
        .filter(|c| !matches!(c, '"' | '\\' | '\r' | '\n' | '\0'))
        .collect();
    let header_filename = if safe_filename.is_empty() {
        "artifact"
    } else {
        &safe_filename
    };

    let mut body = Vec::with_capacity(metadata.len() + data.len() + 256);
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"metadata\"\r\nContent-Type: application/json\r\n\r\n",
    );
    body.extend_from_slice(&metadata);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"file\"; filename=\"");
    body.extend_from_slice(header_filename.as_bytes());
    body.extend_from_slice(b"\"\r\nContent-Type: application/octet-stream\r\n\r\n");
    body.extend_from_slice(data);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");

    Ok((
        format!("multipart/form-data; boundary={boundary}"),
        Bytes::from(body),
    ))
}
