//! Narrow remote HTTP APIs for server capability discovery and file previews.

use bytes::Bytes;
use serde_json::Value;
use talos_app_protocol::requests::{ClientRequestParams, ServerCapabilities};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    FilePreviewCloseRequest, FilePreviewCloseResponse, FilePreviewContent, FilePreviewDescriptor,
    FilePreviewPrepareRequest, FilePreviewReadRequest, LOCAL_COMPUTER_ID,
};

use super::request::http_error;
use super::{
    AppServerClient, ComputerHttpTransport, APP_SERVER_PLUGIN_REQUEST_TIMEOUT,
    APP_SERVER_REQUEST_TIMEOUT,
};

/// Optional inclusive byte range for `GET /v1/file-previews/resources/{previewId}/{resourcePath}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilePreviewByteRange {
    pub start: u64,
    pub end: Option<u64>,
}

/// Raw resource bytes and HTTP metadata returned by a preview resource read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePreviewResourceResponse {
    pub data: Bytes,
    pub content_type: Option<String>,
    pub content_range: Option<String>,
    pub partial: bool,
}

impl AppServerClient {
    fn remote_http(&self) -> TalosResult<&ComputerHttpTransport> {
        self.computer_http.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "This operation requires a remote HTTP Gateway connection.",
            )
        })
    }

    /// Discover optional server capabilities via `GET /v1/capabilities`.
    pub async fn server_capabilities(&self) -> TalosResult<ServerCapabilities> {
        let http = self.remote_http()?;
        let url = http.origin.join("v1/capabilities").map_err(http_error)?;
        let response = http
            .client
            .get(url)
            .bearer_auth(&http.access_token)
            .timeout(APP_SERVER_REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(http_error)?;
        let status = response.status();
        let body = response.json::<Value>().await.map_err(http_error)?;
        let data = super::response::decode_api_response(body)?;
        if !status.is_success() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Server capabilities discovery was rejected.",
            ));
        }
        serde_json::from_value(data).map_err(http_error)
    }

    /// Prepare a scoped file preview via `POST /v1/file-previews`.
    pub async fn prepare_file_preview(
        &self,
        request: FilePreviewPrepareRequest,
    ) -> TalosResult<FilePreviewDescriptor> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        let mut params = ClientRequestParams::FilePreviewPrepare(request);
        if let Some(id) = &http.computer_id {
            params.bind_computer_target(id)?;
        }
        let target = params
            .computer_target()
            .filter(|id| *id != LOCAL_COMPUTER_ID)
            .map(str::to_owned);
        let ClientRequestParams::FilePreviewPrepare(request) = params else {
            unreachable!("FilePreviewPrepare variant cannot change");
        };
        let url = http.origin.join("v1/file-previews").map_err(http_error)?;
        let mut outgoing = http.authorized(http.client.post(url));
        if http.computer_id.is_none() {
            if let Some(id) = &target {
                outgoing = outgoing.header("x-talos-computer", id);
            }
        }
        let timeout = if http.computer_id.is_some() || target.is_some() {
            APP_SERVER_PLUGIN_REQUEST_TIMEOUT
        } else {
            APP_SERVER_REQUEST_TIMEOUT
        };
        let response = http
            .send_authorized(outgoing.json(&request).timeout(timeout))
            .await?;
        ComputerHttpTransport::decode_transfer(response).await
    }

    /// Read a bounded preview chunk via `POST /v1/file-previews/read`.
    pub async fn read_file_preview(
        &self,
        request: FilePreviewReadRequest,
    ) -> TalosResult<FilePreviewContent> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        validate_preview_id(&request.preview_id)?;
        validate_preview_resource_path(&request.resource_path)?;
        let url = http
            .origin
            .join("v1/file-previews/read")
            .map_err(http_error)?;
        let response = http
            .send_authorized(
                http.authorized(http.client.post(url))
                    .header("x-talos-file-transfer", "true")
                    .json(&request)
                    .timeout(APP_SERVER_PLUGIN_REQUEST_TIMEOUT),
            )
            .await?;
        ComputerHttpTransport::decode_transfer(response).await
    }

    /// Read preview resource bytes via `GET /v1/file-previews/resources/{previewId}/{resourcePath}`,
    /// optionally with an HTTP `Range` header.
    pub async fn read_file_preview_resource(
        &self,
        preview_id: &str,
        resource_path: &str,
        range: Option<FilePreviewByteRange>,
    ) -> TalosResult<FilePreviewResourceResponse> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        validate_preview_id(preview_id)?;
        validate_preview_resource_path(resource_path)?;
        let mut url = http.origin.clone();
        {
            let mut segments = url.path_segments_mut().map_err(|_| {
                TalosError::new(ErrorCode::InvalidRequest, "Expected a Gateway origin.")
            })?;
            segments.pop_if_empty();
            segments.push("v1");
            segments.push("file-previews");
            segments.push("resources");
            segments.push(preview_id);
            for segment in resource_path.split('/') {
                segments.push(segment);
            }
        }
        let mut outgoing = http
            .authorized(http.client.get(url))
            .header("x-talos-file-transfer", "true")
            .timeout(APP_SERVER_PLUGIN_REQUEST_TIMEOUT);
        if let Some(FilePreviewByteRange { start, end }) = range {
            if end.is_some_and(|end| end < start) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Preview byte range end must be >= start.",
                ));
            }
            let header_value = match end {
                Some(end) => format!("bytes={start}-{end}"),
                None => format!("bytes={start}-"),
            };
            outgoing = outgoing.header(reqwest::header::RANGE, header_value);
        }
        let response = http.send_authorized(outgoing).await?;
        let status = response.status();
        if !status.is_success() {
            let bytes = response.bytes().await.map_err(http_error)?;
            if let Some(Err(err)) = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .map(super::response::decode_api_response)
            {
                return Err(err);
            }
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "File preview resource unavailable.",
            ));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let content_range = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let partial = status == reqwest::StatusCode::PARTIAL_CONTENT;
        let data = response.bytes().await.map_err(http_error)?;
        Ok(FilePreviewResourceResponse {
            data,
            content_type,
            content_range,
            partial,
        })
    }

    /// Close a prepared preview via `POST /v1/file-previews/close`.
    pub async fn close_file_preview(
        &self,
        request: FilePreviewCloseRequest,
    ) -> TalosResult<FilePreviewCloseResponse> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        validate_preview_id(&request.preview_id)?;
        let url = http
            .origin
            .join("v1/file-previews/close")
            .map_err(http_error)?;
        let timeout = if http.computer_id.is_some() {
            APP_SERVER_PLUGIN_REQUEST_TIMEOUT
        } else {
            APP_SERVER_REQUEST_TIMEOUT
        };
        let response = http
            .send_authorized(
                http.authorized(http.client.post(url))
                    .json(&request)
                    .timeout(timeout),
            )
            .await?;
        ComputerHttpTransport::decode_transfer(response).await
    }
}

fn validate_preview_id(preview_id: &str) -> TalosResult<()> {
    if preview_id.trim().is_empty()
        || preview_id == "."
        || preview_id == ".."
        || preview_id.contains(['/', '\\', '\0'])
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Preview ID is invalid.",
        ));
    }
    Ok(())
}

fn validate_preview_resource_path(resource_path: &str) -> TalosResult<()> {
    if resource_path.is_empty()
        || resource_path.contains(['\\', '\0'])
        || resource_path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Preview resource path is invalid.",
        ));
    }
    Ok(())
}
