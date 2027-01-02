//! JSON-over-HTTPS Computer connection lifecycle client for Talos Connections.

mod enrolled;
pub use enrolled::{computer_client, notify_network_change};
pub(crate) use enrolled::{Enrollment, EnrollmentError, EnrollmentScope};

use std::{path::Path, time::Duration};

use serde::{de::DeserializeOwned, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    ApiResponse, ComputerListRequest, ComputerListResponse, ConnectionAuth,
    ConnectionHeartbeatRequest, ConnectionHeartbeatResponse, ConnectionLeaseResponse,
    ConnectionRegisterRequest, ConnectionUnregisterResponse, ConnectionVerifyResponse,
    CreateNodeRequest, CreatedNode, DeleteComputerResponse, NodeCredential, NodeHealth, NodeInfo,
    RenameComputerRequest, RotateCredentialRequest, SetComputerStatusRequest,
    HEADER_CONNECTION_NODE_ID, PATH_CONNECTION_HEARTBEAT, PATH_CONNECTION_REGISTER,
    PATH_CONNECTION_RENEW_LEASE, PATH_CONNECTION_UNREGISTER, PATH_CONNECTION_VERIFY,
};

#[derive(Debug, Clone)]
pub struct ConnectionsClient {
    http: reqwest::Client,
    base_url: String,
}

impl ConnectionsClient {
    pub fn new(endpoint: &str, tls_ca_pem: Option<&str>) -> TalosResult<Self> {
        let base_url = validate_endpoint(endpoint)?;
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(pem) = tls_ca_pem {
            let certificates =
                reqwest::Certificate::from_pem_bundle(pem.as_bytes()).map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::InvalidRequest,
                        "Connection TLS CA bundle is invalid.",
                        error,
                    )
                })?;
            if certificates.is_empty() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Connection TLS CA bundle contains no certificates.",
                ));
            }
            builder = builder.tls_built_in_root_certs(false);
            for certificate in certificates {
                builder = builder.add_root_certificate(certificate);
            }
        }
        let http = builder.build().map_err(|error| {
            TalosError::internal_with_source("Configure connection HTTP client.", error)
        })?;
        Ok(Self { http, base_url })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn from_ca_file(endpoint: &str, trusted_ca_file: Option<&Path>) -> TalosResult<Self> {
        let pem = trusted_ca_file
            .map(|path| {
                std::fs::read_to_string(path).map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::InvalidRequest,
                        "Cannot read connection TLS CA file.",
                        error,
                    )
                })
            })
            .transpose()?;
        Self::new(endpoint, pem.as_deref())
    }

    pub async fn register(
        &self,
        credential: &ConnectionAuth,
        request: ConnectionRegisterRequest,
    ) -> TalosResult<ConnectionLeaseResponse> {
        self.post_json(PATH_CONNECTION_REGISTER, credential, Some(&request))
            .await
    }

    pub async fn verify(
        &self,
        credential: &ConnectionAuth,
    ) -> TalosResult<ConnectionVerifyResponse> {
        self.post_json::<(), ConnectionVerifyResponse>(PATH_CONNECTION_VERIFY, credential, None)
            .await
    }

    pub async fn renew_lease(
        &self,
        lease: &ConnectionAuth,
    ) -> TalosResult<ConnectionLeaseResponse> {
        self.post_json::<(), ConnectionLeaseResponse>(PATH_CONNECTION_RENEW_LEASE, lease, None)
            .await
    }

    pub async fn heartbeat(
        &self,
        lease: &ConnectionAuth,
        health: NodeHealth,
    ) -> TalosResult<ConnectionHeartbeatResponse> {
        let (response, _hint) = self.heartbeat_with_route_hint(lease, health).await?;
        Ok(response)
    }

    /// Send the strict P9 heartbeat body and also extract the optional
    /// `x-talos-route-state-revision` response header hint without changing wire JSON.
    pub async fn heartbeat_with_route_hint(
        &self,
        lease: &ConnectionAuth,
        health: NodeHealth,
    ) -> TalosResult<(ConnectionHeartbeatResponse, Option<u64>)> {
        self.post_json_with_hint(
            PATH_CONNECTION_HEARTBEAT,
            lease,
            Some(&ConnectionHeartbeatRequest { health }),
        )
        .await
    }

    pub async fn unregister(
        &self,
        lease: &ConnectionAuth,
    ) -> TalosResult<ConnectionUnregisterResponse> {
        self.post_json::<(), ConnectionUnregisterResponse>(PATH_CONNECTION_UNREGISTER, lease, None)
            .await
    }

    pub async fn list_computers(
        &self,
        access_token: &str,
        query: &ComputerListRequest,
    ) -> TalosResult<ComputerListResponse> {
        let mut url = self.computers_url(None, None)?;
        if query.query.is_some() || query.cursor.is_some() || query.limit.is_some() {
            let mut pairs = url.query_pairs_mut();
            if let Some(search) = query.query.as_deref() {
                pairs.append_pair("query", search);
            }
            if let Some(cursor) = query.cursor.as_deref() {
                pairs.append_pair("cursor", cursor);
            }
            if let Some(limit) = query.limit {
                pairs.append_pair("limit", &limit.to_string());
            }
        }
        self.request_bearer::<(), ComputerListResponse>(
            reqwest::Method::GET,
            url,
            access_token,
            None,
        )
        .await
    }

    pub async fn get_computer(&self, access_token: &str, node_id: &str) -> TalosResult<NodeInfo> {
        let url = self.computers_url(Some(node_id), None)?;
        self.request_bearer::<(), NodeInfo>(reqwest::Method::GET, url, access_token, None)
            .await
    }

    pub async fn create_computer(
        &self,
        access_token: &str,
        request: &CreateNodeRequest,
    ) -> TalosResult<CreatedNode> {
        let url = self.computers_url(None, None)?;
        self.request_bearer(reqwest::Method::POST, url, access_token, Some(request))
            .await
    }

    pub async fn rename_computer(
        &self,
        access_token: &str,
        node_id: &str,
        request: &RenameComputerRequest,
    ) -> TalosResult<NodeInfo> {
        let url = self.computers_url(Some(node_id), Some("name"))?;
        self.request_bearer(reqwest::Method::PATCH, url, access_token, Some(request))
            .await
    }

    pub async fn set_computer_status(
        &self,
        access_token: &str,
        node_id: &str,
        request: &SetComputerStatusRequest,
    ) -> TalosResult<NodeInfo> {
        let url = self.computers_url(Some(node_id), Some("status"))?;
        self.request_bearer(reqwest::Method::PUT, url, access_token, Some(request))
            .await
    }

    pub async fn rotate_computer_credential(
        &self,
        access_token: &str,
        node_id: &str,
        request: &RotateCredentialRequest,
    ) -> TalosResult<NodeCredential> {
        let url = self.computers_url(Some(node_id), Some("credential"))?;
        self.request_bearer(reqwest::Method::POST, url, access_token, Some(request))
            .await
    }

    pub async fn delete_computer(
        &self,
        access_token: &str,
        node_id: &str,
    ) -> TalosResult<DeleteComputerResponse> {
        let url = self.computers_url(Some(node_id), None)?;
        self.request_bearer::<(), DeleteComputerResponse>(
            reqwest::Method::DELETE,
            url,
            access_token,
            None,
        )
        .await
    }

    fn computers_url(
        &self,
        node_id: Option<&str>,
        suffix: Option<&str>,
    ) -> TalosResult<reqwest::Url> {
        let mut url = reqwest::Url::parse(&self.base_url).map_err(|error| {
            TalosError::internal_with_source("Parse connection base URL.", error)
        })?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|()| TalosError::internal("Connection base URL cannot be a base."))?;
            segments.pop_if_empty().push("v1").push("computers");
            if let Some(node_id) = node_id {
                let trimmed = node_id.trim();
                if trimmed.is_empty() || matches!(trimmed, "." | "..") {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Computer ID is invalid.",
                    ));
                }
                segments.push(node_id);
            }
            if let Some(suffix) = suffix {
                segments.push(suffix);
            }
        }
        Ok(url)
    }

    async fn request_bearer<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        url: reqwest::Url,
        access_token: &str,
        body: Option<&Req>,
    ) -> TalosResult<Resp> {
        if access_token.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Access token is required.",
            ));
        }

        let mut builder = self.http.request(method, url).bearer_auth(access_token);
        if let Some(payload) = body {
            builder = builder.json(payload);
        }
        send_api_request(builder).await
    }

    async fn post_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        auth: &ConnectionAuth,
        body: Option<&Req>,
    ) -> TalosResult<Resp> {
        let (data, _hint) = self.post_json_with_hint(path, auth, body).await?;
        Ok(data)
    }

    async fn post_json_with_hint<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        auth: &ConnectionAuth,
        body: Option<&Req>,
    ) -> TalosResult<(Resp, Option<u64>)> {
        if auth.node_id.trim().is_empty() || auth.token.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Connection authentication credentials are required.",
            ));
        }

        let url = format!("{}{path}", self.base_url);
        let mut builder = self
            .http
            .post(url)
            .header(HEADER_CONNECTION_NODE_ID, &auth.node_id)
            .bearer_auth(&auth.token);
        if let Some(payload) = body {
            builder = builder.json(payload);
        }
        send_api_request_with_hint(builder).await
    }
}

async fn send_api_request<Resp: DeserializeOwned>(
    builder: reqwest::RequestBuilder,
) -> TalosResult<Resp> {
    let (data, _hint) = send_api_request_with_hint(builder).await?;
    Ok(data)
}

async fn send_api_request_with_hint<Resp: DeserializeOwned>(
    builder: reqwest::RequestBuilder,
) -> TalosResult<(Resp, Option<u64>)> {
    let response = builder.send().await.map_err(transport_error)?;
    let status = response.status();
    let route_state_hint = response
        .headers()
        .get(talos_types::computer_routes::HEADER_ROUTE_STATE_HINT)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|&rev| rev > 0);
    let bytes = response.bytes().await.map_err(transport_error)?;

    match serde_json::from_slice::<ApiResponse<Resp>>(&bytes) {
        Ok(ApiResponse::Success { data }) => {
            if status.is_success() {
                Ok((data, route_state_hint))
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
                    "Connection server returned an invalid response.",
                    decode_error,
                ))
            }
        }
    }
}

fn validate_endpoint(endpoint: &str) -> TalosResult<String> {
    let endpoint = reqwest::Url::parse(endpoint).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Connection endpoint is invalid.",
            error,
        )
    })?;
    let loopback = endpoint.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if !(endpoint.scheme() == "https" || (endpoint.scheme() == "http" && loopback))
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Connection endpoint requires HTTPS, except for explicit local loopback development.",
        ));
    }
    Ok(endpoint.as_str().trim_end_matches('/').to_owned())
}

fn transport_error(error: reqwest::Error) -> TalosError {
    let code = if error.is_timeout() {
        ErrorCode::Timeout
    } else {
        ErrorCode::ServiceUnavailable
    };
    TalosError::from_source(
        code,
        "Connection server request failed.",
        error.without_url(),
    )
}

fn status_error(status: reqwest::StatusCode) -> TalosError {
    let code = match status {
        reqwest::StatusCode::UNAUTHORIZED => ErrorCode::Unauthenticated,
        reqwest::StatusCode::FORBIDDEN => ErrorCode::PermissionDenied,
        reqwest::StatusCode::NOT_FOUND => ErrorCode::ResourceNotFound,
        reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::GATEWAY_TIMEOUT => {
            ErrorCode::Timeout
        }
        status if status.is_server_error() => ErrorCode::ServiceUnavailable,
        _ => ErrorCode::InvalidRequest,
    };
    TalosError::new(
        code,
        format!("Connection server returned HTTP {}.", status.as_u16()),
    )
}

#[cfg(test)]
#[path = "connections_client_tests.rs"]
mod tests;
