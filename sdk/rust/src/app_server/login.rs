//! Browser login has no account credential or Computer scope, including on an existing client.

use reqwest::{Client, RequestBuilder, Url};
use serde::de::DeserializeOwned;
use talos_app_protocol::requests::ClientRequestParams;
use talos_error::{TalosError, TalosResult};

use super::request::{gateway_http_client, http_error};
use super::{ComputerHttpTransport, APP_SERVER_REQUEST_TIMEOUT};
use crate::{
    CloudLoginCancelRequest, CloudLoginCancelResponse, CloudLoginStartRequest,
    CloudLoginStartResponse, CloudLoginStatusRequest, CloudLoginStatusResponse,
    GatewayClientConfig,
};

/// Credential-free browser login. Use the authenticated status token to connect a Gateway client.
pub struct GatewayLoginClient {
    client: Client,
    origin: Url,
}

impl GatewayLoginClient {
    pub fn connect(endpoint: &str, trusted_ca_pem: Option<&[u8]>) -> TalosResult<Self> {
        let origin = GatewayClientConfig::parse_origin(endpoint)?;
        let client = gateway_http_client(&origin, trusted_ca_pem, true)?;
        Ok(Self { client, origin })
    }

    pub async fn start_cloud_login(
        &self,
        request: CloudLoginStartRequest,
    ) -> TalosResult<CloudLoginStartResponse> {
        self.send(ClientRequestParams::AuthLoginStart(request))
            .await
    }

    pub async fn cloud_login_status(
        &self,
        request: CloudLoginStatusRequest,
    ) -> TalosResult<CloudLoginStatusResponse> {
        self.send(ClientRequestParams::AuthLoginStatus(request))
            .await
    }

    pub async fn cancel_cloud_login(
        &self,
        request: CloudLoginCancelRequest,
    ) -> TalosResult<CloudLoginCancelResponse> {
        self.send(ClientRequestParams::AuthLoginCancel(request))
            .await
    }

    async fn send<T: DeserializeOwned>(&self, params: ClientRequestParams) -> TalosResult<T> {
        let request = login_request(&self.client, &self.origin, &params)?
            .ok_or_else(TalosError::authorization_denied)?;
        send_login(request).await
    }
}

pub(super) fn login_request(
    client: &Client,
    origin: &Url,
    params: &ClientRequestParams,
) -> TalosResult<Option<RequestBuilder>> {
    use ClientRequestParams as P;
    let url = |path| origin.join(path).map_err(http_error);
    Ok(Some(match params {
        P::AuthLoginStart(req) => client.post(url("v1/auth/login/start")?).json(req),
        P::AuthLoginStatus(req) => client.get(url("v1/auth/login/status")?).query(req),
        P::AuthLoginCancel(req) => client.post(url("v1/auth/login/cancel")?).json(req),
        _ => return Ok(None),
    }))
}

pub(super) async fn send_login<T: DeserializeOwned>(request: RequestBuilder) -> TalosResult<T> {
    let response = request
        .timeout(APP_SERVER_REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(http_error)?;
    ComputerHttpTransport::decode_response(response).await
}
