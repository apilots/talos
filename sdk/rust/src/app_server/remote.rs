//! Remote HTTP APIs for discovery, LLM settings and file previews.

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

/// The browser returns either a one-time authorization code or a provider error.
pub enum McpOAuthCallback<'a> {
    AuthorizationCode(&'a str),
    ProviderError(&'a str),
}

/// The Gateway returns health directly, outside the usual API envelope.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct GatewayHealth {
    pub status: String,
    pub service: String,
    pub timestamp: String,
    pub auth_enabled: bool,
    pub cloud_auth_url: Option<String>,
}

impl AppServerClient {
    pub(super) fn remote_http(&self) -> TalosResult<&ComputerHttpTransport> {
        self.computer_http.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "This operation requires a remote HTTP Gateway connection.",
            )
        })
    }

    /// Build the Gateway browser redirect without adding any Gateway credentials.
    /// The callback contains sensitive query values. Do not log it.
    pub fn mcp_oauth_callback_url(
        &self,
        state: &str,
        outcome: McpOAuthCallback<'_>,
        issuer: Option<&str>,
    ) -> TalosResult<reqwest::Url> {
        let mut url = self
            .remote_http()?
            .origin
            .join("v1/mcp/oauth/callback")
            .map_err(http_error)?;
        let (key, value, limit) = match outcome {
            McpOAuthCallback::AuthorizationCode(code) => ("code", code, 4096),
            McpOAuthCallback::ProviderError(error) => ("error", error, 256),
        };
        let invalid = || TalosError::new(ErrorCode::InvalidRequest, "Invalid MCP OAuth callback.");
        if state.is_empty()
            || state.len() > 4096
            || value.is_empty()
            || value.len() > limit
            || issuer.is_some_and(str::is_empty)
        {
            return Err(invalid());
        }
        url.query_pairs_mut()
            .append_pair("state", state)
            .append_pair(key, value);
        if let Some(issuer) = issuer {
            url.query_pairs_mut().append_pair("iss", issuer);
        }
        if url.query().is_some_and(|query| query.len() > 8192) {
            return Err(invalid());
        }
        Ok(url)
    }

    /// Probe the unauthenticated Gateway health endpoint.
    pub async fn health(&self) -> TalosResult<GatewayHealth> {
        let http = self.remote_http()?;
        let url = http.origin.join("health").map_err(http_error)?;
        http.client
            .get(url)
            .timeout(APP_SERVER_REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(http_error)?
            .error_for_status()
            .map_err(http_error)?
            .json()
            .await
            .map_err(http_error)
    }

    /// Discover optional server capabilities via `GET /v1/capabilities`.
    pub async fn server_capabilities(&self) -> TalosResult<ServerCapabilities> {
        let http = self.remote_http()?;
        let url = http.origin.join("v1/capabilities").map_err(http_error)?;
        let response = http
            .send_authorized(
                http.client
                    .get(url)
                    .bearer_auth(&http.access_token)
                    .timeout(APP_SERVER_REQUEST_TIMEOUT),
            )
            .await?;
        ComputerHttpTransport::decode_response(response).await
    }

    /// Read the selected Computer's LLM settings via `GET /v1/llm`.
    pub async fn get_llm(&self) -> TalosResult<crate::ConfigResponse> {
        self.llm_request(None).await
    }

    /// Replace the selected Computer's LLM settings via `PUT /v1/llm`.
    pub async fn update_llm(
        &self,
        config: &crate::LlmConfig,
    ) -> TalosResult<crate::ConfigResponse> {
        self.llm_request(Some(config)).await
    }

    async fn llm_request(
        &self,
        config: Option<&crate::LlmConfig>,
    ) -> TalosResult<crate::ConfigResponse> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        let url = http.origin.join("v1/llm").map_err(http_error)?;
        let mut request = match config {
            Some(config) => http.client.put(url).json(config),
            None => http.client.get(url),
        };
        if let Some(id) = &http.computer_id {
            request = request.query(&[("nodeId", id)]);
        }
        let response = http
            .send_authorized(http.authorized(request).timeout(APP_SERVER_REQUEST_TIMEOUT))
            .await?;
        ComputerHttpTransport::decode_response(response).await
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
        ComputerHttpTransport::decode_response(response).await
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
        ComputerHttpTransport::decode_response(response).await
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
        let expected = if let Some(FilePreviewByteRange { start, end }) = range {
            let invalid = || TalosError::internal("Unexpected preview byte range.");
            let header = content_range.as_deref().ok_or_else(invalid)?;
            let size = header
                .split_once('/')
                .and_then(|(_, total)| total.parse::<u64>().ok())
                .filter(|total| *total > start)
                .ok_or_else(invalid)?;
            let last = end.unwrap_or(size - 1).min(size - 1);
            if !partial || header != format!("bytes {start}-{last}/{size}") {
                return Err(invalid());
            }
            Some(last - start + 1)
        } else {
            None
        };
        let data = response.bytes().await.map_err(http_error)?;
        if expected.is_some_and(|len| len != data.len() as u64) {
            return Err(TalosError::internal("Incomplete preview response."));
        }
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
        ComputerHttpTransport::decode_response(response).await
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
