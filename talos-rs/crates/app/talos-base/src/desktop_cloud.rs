//! Connect native desktop media and forward ordinary remote jobs to their Server.
use std::time::Duration;

use reqwest::{Client, Method, Url};
use serde_json::Value;
use talos_app_protocol::requests::{ClientRequest, ClientRequestParams};
use talos_config::ConnectionsConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::Actor;
use talos_types::{ApiResponse, UserCurrentResponse};

use super::application_host::ApplicationHost;

pub(super) const SERVER_TICKET: &str = "server:";

pub(super) struct CloudCall {
    params: Option<Box<ClientRequestParams>>,
    method: Method,
    path: &'static str,
    body: Option<Value>,
    computer_id: Option<String>,
    file_transfer: bool,
}

impl CloudCall {
    pub async fn for_request(
        actor: &Actor,
        request: &ClientRequest,
        host: &ApplicationHost,
    ) -> TalosResult<Option<Self>> {
        let Some(computer) = request
            .computer_id
            .as_deref()
            .or_else(|| request.params.computer_target())
        else {
            return Ok(None);
        };
        if computer == talos_types::LOCAL_COMPUTER_ID
            || computer == host.local_computer_id().await?
        {
            return Ok(None);
        }
        if actor.auth_disabled {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Sign in before accessing a remote Computer.",
            ));
        }
        let mut params = request.params.clone();
        params.bind_computer_target(computer)?;
        if std::env::var_os(crate::connections_client::PROFILE_ENV).is_some() {
            return Ok(Some(Self {
                params: Some(Box::new(params)),
                method: Method::POST,
                path: "/v1/app/request",
                body: None,
                computer_id: Some(computer.into()),
                file_transfer: request.params.is_file_transfer(),
            }));
        }
        let (path, body) = match &params {
            talos_app_protocol::requests::ClientRequestParams::DesktopOpen(request) => {
                ("/v1/desktop/open", value(request)?)
            }
            params => ("/v1/app/request", value(params)?),
        };
        Ok(Some(Self {
            params: None,
            method: Method::POST,
            path,
            body: Some(body),
            computer_id: Some(computer.into()),
            file_transfer: request.params.is_file_transfer(),
        }))
    }
}

/// Route the personal host's typed HTTP endpoint through the same Connections
/// client and account checks as native Desktop requests.
pub(super) struct PersonalComputerRouter {
    host: std::sync::Arc<ApplicationHost>,
    cloud: tokio::sync::OnceCell<DesktopCloud>,
}

impl PersonalComputerRouter {
    pub(super) fn new(host: std::sync::Arc<ApplicationHost>) -> Self {
        Self {
            host,
            cloud: Default::default(),
        }
    }
}

impl talos_gateway_http::ProductRequestRouter for PersonalComputerRouter {
    fn route<'a>(
        &'a self,
        actor: Actor,
        computer_id: String,
        request: axum::extract::Request,
    ) -> talos_gateway_http::ProductRouteFuture<'a> {
        use axum::{extract::FromRequest, response::IntoResponse, Json};
        use talos_app_protocol::requests::ClientRequestParams;
        use talos_gateway_http::ProductRoute;

        Box::pin(async move {
            if computer_id == self.host.local_computer_id().await? {
                return Ok(ProductRoute::Local(request));
            }
            let Json(params) = Json::<ClientRequestParams>::from_request(request, &())
                .await
                .map_err(|_| {
                    TalosError::new(ErrorCode::InvalidRequest, "Invalid Computer request.")
                })?;
            let request = ClientRequest {
                computer_id: Some(computer_id),
                method: params.method(),
                params,
            };
            let call = CloudCall::for_request(&actor, &request, &self.host)
                .await?
                .ok_or_else(TalosError::authorization_denied)?;
            let cloud = self
                .cloud
                .get_or_try_init(|| async { DesktopCloud::new(&self.host.config.connections) })
                .await?;
            let data = cloud.send(&actor, call).await?;
            Ok(ProductRoute::Remote(
                Json(ApiResponse::success(data)).into_response(),
            ))
        })
    }
}

struct PendingViewer {
    client: talos_sdk::AppServerClient,
    stream: String,
    ticket: String,
    user: String,
    token_digest: ring::digest::Digest,
    expires: i64,
}

pub(super) struct DesktopCloud {
    client: Client,
    origin: Url,
    config: ConnectionsConfig,
    viewers: std::sync::Arc<tokio::sync::Mutex<std::collections::HashMap<String, PendingViewer>>>,
}

impl DesktopCloud {
    pub fn new(config: &ConnectionsConfig) -> TalosResult<Self> {
        let origin = Url::parse(&config.base_url).map_err(|_| invalid_origin())?;
        let host = origin.host_str().ok_or_else(invalid_origin)?;
        let loopback = host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback());
        if (origin.scheme() != "https" && !(origin.scheme() == "http" && loopback))
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
        {
            return Err(invalid_origin());
        }
        let mut client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(60));
        if let Some(certificate) =
            talos_service::read_trusted_ca(config.trusted_ca_file.as_deref())?
        {
            for root in
                reqwest::Certificate::from_pem_bundle(&certificate).map_err(request_error)?
            {
                client = client.add_root_certificate(root);
            }
        }
        Ok(Self {
            config: config.clone(),
            viewers: Default::default(),
            client: client.build().map_err(request_error)?,
            origin,
        })
    }

    pub async fn send(&self, actor: &Actor, call: CloudCall) -> TalosResult<Value> {
        let token = actor.access_token.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Sign in to manage a cloud Computer.",
            )
        })?;
        if let Some(params) = call.params {
            let computer = call
                .computer_id
                .as_deref()
                .ok_or_else(TalosError::authorization_denied)?;
            let client = crate::connections_client::computer_client(&self.config, actor, computer)?;
            let desktop = matches!(*params, ClientRequestParams::DesktopOpen(_));
            let result = client.send_computer_request(*params).await?;
            if !desktop {
                return Ok(result);
            }
            let mut grant: talos_types::DesktopViewGrant =
                serde_json::from_value(result).map_err(|_| TalosError::authorization_denied())?;
            self.retain_viewer(actor, client, &mut grant).await?;
            return value(&grant);
        }
        match self.request(token, &call).await {
            Err(error) if error.is_code(ErrorCode::Unauthenticated) => {
                // A fresh Server admits this Desktop's Cloud token through the
                // same explicit bootstrap route used by Web. An auth rejection
                // precedes all effects of the management methods above.
                let identity: UserCurrentResponse = self
                    .request(
                        token,
                        &CloudCall {
                            params: None,
                            method: Method::GET,
                            path: "/v1/user",
                            body: None,
                            computer_id: None,
                            file_transfer: false,
                        },
                    )
                    .await?;
                if identity.user.user_id != actor.user_id {
                    return Err(TalosError::authorization_denied());
                }
                self.request(token, &call).await
            }
            result => result,
        }
    }

    async fn request<T: serde::de::DeserializeOwned>(
        &self,
        token: &str,
        call: &CloudCall,
    ) -> TalosResult<T> {
        let url = self.origin.join(call.path).map_err(|_| invalid_origin())?;
        let mut request = self
            .client
            .request(call.method.clone(), url)
            .timeout(Duration::from_secs(60))
            .bearer_auth(token);
        if call.file_transfer {
            request = request.header("x-talos-file-transfer", "true");
        }
        if let Some(computer) = &call.computer_id {
            request = request.header("x-talos-computer", computer);
        }
        if let Some(body) = &call.body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(request_error)?;
        let status = response.status();
        match response
            .json::<ApiResponse<T>>()
            .await
            .map_err(request_error)?
        {
            ApiResponse::Error { error } => Err(error.into()),
            ApiResponse::Success { data } if status.is_success() => Ok(data),
            ApiResponse::Success { .. } => Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "The Computer Server returned an invalid response.",
            )),
        }
    }
}

fn value(request: &impl serde::Serialize) -> TalosResult<Value> {
    serde_json::to_value(request).map_err(|error| {
        TalosError::internal_with_source("Could not encode the Computer management request.", error)
    })
}

fn invalid_origin() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, "Invalid Computer Server origin.")
}

fn request_error(error: reqwest::Error) -> TalosError {
    TalosError::from_source(
        if error.is_timeout() {
            ErrorCode::Timeout
        } else {
            ErrorCode::ServiceUnavailable
        },
        "Could not reach the Computer Server.",
        error.without_url(),
    )
}

#[path = "desktop_cloud_stream.rs"]
mod stream;

#[cfg(test)]
#[path = "desktop_cloud_tests.rs"]
mod tests;
