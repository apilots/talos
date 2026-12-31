//! Fixed-origin HTTPS outbound Host -> Control transport for `route-state`,
//! `redeem` and `authorization-sync`.
//!
//! Authenticates strictly with Host lease [`ConnectionAuth`] credentials
//! (`x-talos-node-id` + lease token matching `talos-connections`'s `ConnAuth`),
//! never accepts or forwards Cloud user bearer tokens, rejects non-HTTPS
//! origins and HTTP redirects, and enforces bounded timeouts and response sizes.

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde::{de::DeserializeOwned, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{
    parse_command_fence_version_header, AuthorizationSyncRequest, AuthorizationSyncResponse,
    ConnectorCommand, HostRouteStateRequest, HostRouteStateResponse, RedeemRouteGrantRequest,
    RedeemRouteGrantResponse, RouteStateRequestFenceHeaders, RouteStateResponseFenceHeaders,
    HEADER_ROUTE_COMMAND, HEADER_ROUTE_COMMAND_ACK, HEADER_ROUTE_COMMAND_FENCE_VERSION,
    HEADER_ROUTE_CONNECTOR_STATE, PATH_HOST_AUTHORIZATION_SYNC, PATH_HOST_GRANT_REDEEM,
    PATH_HOST_ROUTE_STATE,
};
use talos_types::{ApiResponse, ConnectionAuth, HEADER_CONNECTION_NODE_ID};

use crate::connector_supervisor::RouteStatePullClient;
use crate::remote_sessions::{RemoteControlTransport, DEFAULT_SYNC_TIMEOUT};

/// Default TCP + TLS connect timeout for outbound Host -> Control calls (3 s).
pub const DEFAULT_CONTROL_CONNECT_TIMEOUT: Duration = DEFAULT_SYNC_TIMEOUT;
/// Default request timeout for `POST /v1/connections/redeem` (3 s).
pub const DEFAULT_CONTROL_REDEEM_TIMEOUT: Duration = DEFAULT_SYNC_TIMEOUT;
/// Default request timeout for `POST /v1/connections/route-state` (5 s).
pub const DEFAULT_CONTROL_STATE_TIMEOUT: Duration = Duration::from_secs(5);
/// Default maximum response body size accepted from Control (1 MiB).
pub const DEFAULT_MAX_CONTROL_RESPONSE_BYTES: usize = 1024 * 1024;

/// Tunable bounds for [`RouteControlClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteControlClientConfig {
    pub connect_timeout: Duration,
    pub sync_timeout: Duration,
    pub redeem_timeout: Duration,
    pub state_timeout: Duration,
    pub max_response_bytes: usize,
}

impl Default for RouteControlClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_CONTROL_CONNECT_TIMEOUT,
            sync_timeout: DEFAULT_SYNC_TIMEOUT,
            redeem_timeout: DEFAULT_CONTROL_REDEEM_TIMEOUT,
            state_timeout: DEFAULT_CONTROL_STATE_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_CONTROL_RESPONSE_BYTES,
        }
    }
}

impl RouteControlClientConfig {
    fn validate(&self) -> TalosResult<()> {
        if self.connect_timeout.is_zero()
            || self.sync_timeout.is_zero()
            || self.redeem_timeout.is_zero()
            || self.state_timeout.is_zero()
            || self.max_response_bytes == 0
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Route control client timeouts and size limits must be greater than zero.",
            ));
        }
        Ok(())
    }
}

/// Narrow Host -> Control state exchange boundary for `ConnectorSupervisor`.
#[async_trait]
pub trait RouteControlStateTransport: Send + Sync {
    async fn post_route_state(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
    ) -> TalosResult<HostRouteStateResponse>;

    async fn post_route_state_with_fence(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
        _fence_headers: RouteStateRequestFenceHeaders,
    ) -> TalosResult<(HostRouteStateResponse, RouteStateResponseFenceHeaders)> {
        let response = self.post_route_state(lease, request).await?;
        Ok((response, RouteStateResponseFenceHeaders::default()))
    }
}

/// Fixed-origin HTTPS Host -> Control client implementing both
/// [`RemoteControlTransport`] (`redeem`, `authorization-sync`) and
/// [`RouteControlStateTransport`] (`route-state`).
#[derive(Debug, Clone)]
pub struct RouteControlClient {
    http: reqwest::Client,
    base_url: String,
    config: RouteControlClientConfig,
}

impl RouteControlClient {
    /// Construct a fixed-HTTPS Control client with default timeouts.
    pub fn new(endpoint: &str, tls_ca_pem: Option<&str>) -> TalosResult<Self> {
        Self::with_config(endpoint, tls_ca_pem, RouteControlClientConfig::default())
    }

    /// Construct a fixed-HTTPS Control client loading an optional PEM CA bundle from disk.
    pub fn from_ca_file(endpoint: &str, trusted_ca_file: Option<&Path>) -> TalosResult<Self> {
        let pem = trusted_ca_file
            .map(|path| {
                std::fs::read_to_string(path).map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::InvalidRequest,
                        "Cannot read route control TLS CA file.",
                        error,
                    )
                })
            })
            .transpose()?;
        Self::new(endpoint, pem.as_deref())
    }

    /// Construct a fixed-HTTPS Control client with explicit timeouts and limits.
    pub fn with_config(
        endpoint: &str,
        tls_ca_pem: Option<&str>,
        config: RouteControlClientConfig,
    ) -> TalosResult<Self> {
        config.validate()?;
        let base_url = validate_https_control_endpoint(endpoint)?;
        let mut builder = reqwest::Client::builder()
            .connect_timeout(config.connect_timeout)
            .redirect(reqwest::redirect::Policy::none());

        if let Some(pem) = tls_ca_pem {
            let certificates =
                reqwest::Certificate::from_pem_bundle(pem.as_bytes()).map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::InvalidRequest,
                        "Route control TLS CA bundle is invalid.",
                        error,
                    )
                })?;
            if certificates.is_empty() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Route control TLS CA bundle contains no certificates.",
                ));
            }
            builder = builder.tls_built_in_root_certs(false);
            for certificate in certificates {
                builder = builder.add_root_certificate(certificate);
            }
        }

        let http = builder.build().map_err(|error| {
            TalosError::internal_with_source("Configure route control HTTPS client.", error)
        })?;
        Ok(Self {
            http,
            base_url,
            config,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// `POST /v1/connections/route-state` authenticated by the active Host lease.
    pub async fn post_route_state(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
    ) -> TalosResult<HostRouteStateResponse> {
        let (response, _) = self
            .post_route_state_with_fence(lease, request, RouteStateRequestFenceHeaders::default())
            .await?;
        Ok(response)
    }

    /// `POST /v1/connections/route-state` with optional negotiated command-fence
    /// request/response headers.
    pub async fn post_route_state_with_fence(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
        fence_headers: RouteStateRequestFenceHeaders,
    ) -> TalosResult<(HostRouteStateResponse, RouteStateResponseFenceHeaders)> {
        request.validate().map_err(TalosError::from)?;
        let extra_headers = encode_request_fence_headers(&fence_headers)?;
        let (response, raw_headers): (HostRouteStateResponse, reqwest::header::HeaderMap) = self
            .post_lease_json_with_headers(
                PATH_HOST_ROUTE_STATE,
                lease,
                &request,
                &extra_headers,
                self.config.state_timeout,
            )
            .await?;
        response.validate().map_err(TalosError::from)?;
        let response_fence = decode_response_fence_headers(&raw_headers)?;
        Ok((response, response_fence))
    }

    async fn post_lease_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        lease: &ConnectionAuth,
        body: &Req,
        timeout: Duration,
    ) -> TalosResult<Resp> {
        let (resp, _) = self
            .post_lease_json_with_headers(path, lease, body, &[], timeout)
            .await?;
        Ok(resp)
    }

    async fn post_lease_json_with_headers<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        lease: &ConnectionAuth,
        body: &Req,
        extra_headers: &[(&'static str, String)],
        timeout: Duration,
    ) -> TalosResult<(Resp, reqwest::header::HeaderMap)> {
        if lease.node_id.trim().is_empty() || lease.token.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Active Host lease credentials are required.",
            ));
        }

        let url = format!("{}{path}", self.base_url);
        let mut builder = self
            .http
            .post(url)
            .timeout(timeout)
            .header(HEADER_CONNECTION_NODE_ID, &lease.node_id)
            .bearer_auth(&lease.token);
        for (name, value) in extra_headers {
            builder = builder.header(*name, value);
        }
        let response = builder.json(body).send().await.map_err(transport_error)?;

        let status = response.status();
        if status.is_redirection() {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Control server HTTP redirect was rejected.",
            ));
        }
        let headers = response.headers().clone();

        let bytes = read_bounded_body(response, self.config.max_response_bytes).await?;

        match serde_json::from_slice::<ApiResponse<Resp>>(&bytes) {
            Ok(ApiResponse::Success { data }) => {
                if status.is_success() {
                    Ok((data, headers))
                } else {
                    Err(status_error(status))
                }
            }
            Ok(ApiResponse::Error { error }) => Err(error.into()),
            Err(decode_error) => {
                if !status.is_success() {
                    Err(status_error(status))
                } else {
                    Err(TalosError::from_source(
                        ErrorCode::ServiceUnavailable,
                        "Control server returned an invalid JSON response.",
                        decode_error,
                    ))
                }
            }
        }
    }
}

#[async_trait]
impl RouteControlStateTransport for RouteControlClient {
    async fn post_route_state(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
    ) -> TalosResult<HostRouteStateResponse> {
        RouteControlClient::post_route_state(self, lease, request).await
    }

    async fn post_route_state_with_fence(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
        fence_headers: RouteStateRequestFenceHeaders,
    ) -> TalosResult<(HostRouteStateResponse, RouteStateResponseFenceHeaders)> {
        RouteControlClient::post_route_state_with_fence(self, lease, request, fence_headers).await
    }
}

#[async_trait]
impl RouteStatePullClient for RouteControlClient {
    async fn exchange_route_state(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
    ) -> TalosResult<HostRouteStateResponse> {
        RouteControlClient::post_route_state(self, lease, request).await
    }

    async fn exchange_route_state_with_fence(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
        fence_headers: RouteStateRequestFenceHeaders,
    ) -> TalosResult<(HostRouteStateResponse, RouteStateResponseFenceHeaders)> {
        RouteControlClient::post_route_state_with_fence(self, lease, request, fence_headers).await
    }
}

#[async_trait]
impl RemoteControlTransport for RouteControlClient {
    async fn redeem(
        &self,
        lease: &ConnectionAuth,
        request: RedeemRouteGrantRequest,
    ) -> TalosResult<RedeemRouteGrantResponse> {
        request.validate().map_err(TalosError::from)?;
        self.post_lease_json_with_headers(
            PATH_HOST_GRANT_REDEEM,
            lease,
            &request,
            &[("x-talos-actor-profile", "1".into())],
            self.config.redeem_timeout,
        )
        .await
        .map(|(response, _)| response)
    }

    async fn sync_authorization(
        &self,
        lease: &ConnectionAuth,
        request: AuthorizationSyncRequest,
    ) -> TalosResult<AuthorizationSyncResponse> {
        request.validate().map_err(TalosError::from)?;
        let response: AuthorizationSyncResponse = self
            .post_lease_json(
                PATH_HOST_AUTHORIZATION_SYNC,
                lease,
                &request,
                self.config.sync_timeout,
            )
            .await?;
        response
            .validate_against(&request)
            .map_err(TalosError::from)?;
        Ok(response)
    }
}

async fn read_bounded_body(response: reqwest::Response, max_bytes: usize) -> TalosResult<Vec<u8>> {
    if let Some(content_length) = response.content_length() {
        if content_length > max_bytes as u64 {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Control server response exceeds maximum allowed size.",
            ));
        }
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(transport_error)?;
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Control server response exceeds maximum allowed size.",
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn validate_https_control_endpoint(endpoint: &str) -> TalosResult<String> {
    let parsed = reqwest::Url::parse(endpoint).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Route control endpoint URL is invalid.",
            error,
        )
    })?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || parsed.port() == Some(0)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Route control endpoint must be a bare fixed https:// origin.",
        ));
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

fn transport_error(error: reqwest::Error) -> TalosError {
    let code = if error.is_timeout() {
        ErrorCode::Timeout
    } else {
        ErrorCode::ServiceUnavailable
    };
    TalosError::from_source(
        code,
        "Route control HTTPS request failed.",
        error.without_url(),
    )
}

fn encode_request_fence_headers(
    fence: &RouteStateRequestFenceHeaders,
) -> TalosResult<Vec<(&'static str, String)>> {
    let mut out = Vec::new();
    if let Some(version) = fence.protocol_version {
        out.push((HEADER_ROUTE_COMMAND_FENCE_VERSION, version.to_string()));
    }
    if let Some(ack) = &fence.command_ack {
        out.push((
            HEADER_ROUTE_COMMAND_ACK,
            ack.encode_header().map_err(TalosError::from)?,
        ));
    }
    if let Some(state) = &fence.connector_state {
        out.push((
            HEADER_ROUTE_CONNECTOR_STATE,
            state.encode_header().map_err(TalosError::from)?,
        ));
    }
    Ok(out)
}

fn decode_response_fence_headers(
    headers: &reqwest::header::HeaderMap,
) -> TalosResult<RouteStateResponseFenceHeaders> {
    let version = single_header_str(headers, HEADER_ROUTE_COMMAND_FENCE_VERSION)?
        .map(parse_command_fence_version_header)
        .transpose()
        .map_err(TalosError::from)?;
    let command = single_header_str(headers, HEADER_ROUTE_COMMAND)?
        .map(ConnectorCommand::decode_header)
        .transpose()
        .map_err(TalosError::from)?;
    if command.is_some() && version.is_none() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Route command header received without negotiated command-fence version header.",
        ));
    }
    Ok(RouteStateResponseFenceHeaders {
        protocol_version: version,
        command,
    })
}

fn single_header_str<'a>(
    headers: &'a reqwest::header::HeaderMap,
    name: &'static str,
) -> TalosResult<Option<&'a str>> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Duplicate command-fence header in Control response.",
        ));
    }
    let text = first.to_str().map_err(|_| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "Command-fence header in Control response is not valid UTF-8.",
        )
    })?;
    Ok(Some(text))
}

fn status_error(status: reqwest::StatusCode) -> TalosError {
    let code = match status {
        reqwest::StatusCode::UNAUTHORIZED => ErrorCode::Unauthenticated,
        reqwest::StatusCode::FORBIDDEN => ErrorCode::PermissionDenied,
        reqwest::StatusCode::NOT_FOUND => ErrorCode::ResourceNotFound,
        reqwest::StatusCode::CONFLICT => ErrorCode::Conflict,
        reqwest::StatusCode::GONE => ErrorCode::ResourceExpired,
        reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::GATEWAY_TIMEOUT => {
            ErrorCode::Timeout
        }
        status if status.is_server_error() => ErrorCode::ServiceUnavailable,
        _ => ErrorCode::InvalidRequest,
    };
    TalosError::new(
        code,
        format!("Route control server returned HTTP {}.", status.as_u16()),
    )
}
