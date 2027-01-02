//! Connect native desktop media and forward ordinary remote jobs to their Server.
use std::time::Duration;

use reqwest::{Client, Url};
use serde_json::Value;
use talos_app_protocol::requests::{ClientRequest, ClientRequestParams};
use talos_config::ConnectionsConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::Actor;
use talos_types::ApiResponse;

use super::application_host::ApplicationHost;

#[path = "desktop_cloud_clients.rs"]
mod clients;
pub(crate) use clients::{ComputerClients, RequestFence, Selection};

pub(super) const SERVER_TICKET: &str = "server:";
pub(super) const SCOPED_TICKET: &str = "scoped:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewerConsumer {
    DesktopIpc,
    PersonalHttp,
}

pub(super) struct CloudCall {
    computer_id: String,
    params: ClientRequestParams,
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
        Ok(Some(Self {
            computer_id: computer.into(),
            params: request.params.clone(),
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

    pub(super) fn host(&self) -> &std::sync::Arc<ApplicationHost> {
        &self.host
    }

    pub(super) async fn connect_viewer(
        &self,
        actor: &Actor,
        ticket: &str,
        stream_id: &str,
    ) -> TalosResult<agent_protocol::DesktopTransport> {
        let cloud = self
            .cloud
            .get()
            .ok_or_else(TalosError::authorization_denied)?;
        cloud
            .connect_viewer_for(ViewerConsumer::PersonalHttp, actor, ticket, stream_id)
            .await
    }
}

impl talos_gateway_http::ProductRequestRouter for PersonalComputerRouter {
    fn route<'a>(
        &'a self,
        actor: Actor,
        computer_id: String,
        request: axum::extract::Request,
    ) -> talos_gateway_http::ProductRouteFuture<'a> {
        use axum::{extract::FromRequest, http::Method, response::IntoResponse, Json};
        use talos_gateway_http::ProductRoute;

        Box::pin(async move {
            if computer_id == self.host.local_computer_id().await? {
                return Ok(ProductRoute::Local(request));
            }
            let mut params = if *request.method() == Method::POST
                && request.uri().path() == "/v1/desktop/open"
            {
                let Json(open) =
                    Json::<talos_types::DesktopOpenRequest>::from_request(request, &())
                        .await
                        .map_err(|_| {
                            TalosError::new(ErrorCode::InvalidRequest, "Invalid Computer request.")
                        })?;
                ClientRequestParams::DesktopOpen(open)
            } else {
                let Json(params) = Json::<ClientRequestParams>::from_request(request, &())
                    .await
                    .map_err(|_| {
                        TalosError::new(ErrorCode::InvalidRequest, "Invalid Computer request.")
                    })?;
                params
            };
            params.bind_computer_target(&computer_id)?;
            let desktop = matches!(&params, ClientRequestParams::DesktopOpen(_));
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
                .get_or_try_init(|| async {
                    DesktopCloud::for_host(
                        &self.host,
                        &self.host.config.connections,
                        ViewerConsumer::PersonalHttp,
                    )
                })
                .await?;
            let data = cloud.send(&actor, call).await?;
            let response = if desktop {
                (
                    [(axum::http::header::CACHE_CONTROL, "no-store")],
                    Json(ApiResponse::success(data)),
                )
                    .into_response()
            } else {
                Json(ApiResponse::success(data)).into_response()
            };
            Ok(ProductRoute::Remote(response))
        })
    }
}

enum PendingTarget {
    Scoped(Box<Selection>),
    Legacy { fence: Option<RequestFence> },
}

struct PendingViewer {
    consumer: ViewerConsumer,
    target: PendingTarget,
    stream: String,
    ticket: String,
    user: String,
    token_digest: ring::digest::Digest,
    expires: i64,
}

pub(super) struct DesktopCloud {
    consumer: ViewerConsumer,
    host: Option<std::sync::Weak<ApplicationHost>>,
    pub(super) clients: ComputerClients,
    client: Client,
    origin: Url,
    config: ConnectionsConfig,
    viewers: std::sync::Arc<tokio::sync::Mutex<std::collections::HashMap<String, PendingViewer>>>,
}

impl DesktopCloud {
    pub(super) fn for_host(
        host: &std::sync::Arc<ApplicationHost>,
        config: &ConnectionsConfig,
        consumer: ViewerConsumer,
    ) -> TalosResult<Self> {
        let mut cloud = Self::new_for_consumer(config, consumer)?;
        cloud.clients = host
            .background
            .lock()
            .expect("Account refresh tasks lock")
            .clients
            .clone();
        cloud.host = Some(std::sync::Arc::downgrade(host));
        Ok(cloud)
    }

    pub(super) async fn select(&self, actor: &Actor, target: &str) -> TalosResult<Selection> {
        let host = self
            .host
            .as_ref()
            .map(|host| host.upgrade().ok_or_else(TalosError::authorization_denied))
            .transpose()?;
        self.clients
            .select(&self.config, actor, target, host.as_deref())
            .await
    }

    #[cfg(test)]
    pub fn new(config: &ConnectionsConfig) -> TalosResult<Self> {
        Self::new_for_consumer(config, ViewerConsumer::DesktopIpc)
    }

    fn new_for_consumer(config: &ConnectionsConfig, consumer: ViewerConsumer) -> TalosResult<Self> {
        let origin = talos_sdk::GatewayClientConfig::parse_origin(&config.base_url)
            .map_err(|_| invalid_origin())?;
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
            consumer,
            config: config.clone(),
            host: None,
            clients: Default::default(),
            viewers: Default::default(),
            client: client.build().map_err(request_error)?,
            origin,
        })
    }

    pub(super) fn uses_routes(&self) -> bool {
        crate::connections_client::Enrollment::enabled(&self.origin)
    }

    pub async fn send(&self, actor: &Actor, call: CloudCall) -> TalosResult<Value> {
        let desktop = matches!(&call.params, ClientRequestParams::DesktopOpen(_));
        if self.uses_routes() {
            let selection = self.select(actor, &call.computer_id).await?;
            let cancelled = selection.cancellation();
            let result = tokio::select! {
                biased;
                _ = cancelled.cancelled() => return Err(TalosError::authorization_denied()),
                result = selection.client.send_computer_request(call.params) => result?,
            };
            if !desktop {
                return Ok(result);
            }
            let mut grant: talos_types::DesktopViewGrant =
                serde_json::from_value(result).map_err(|_| TalosError::authorization_denied())?;
            self.retain_viewer(
                actor,
                PendingTarget::Scoped(Box::new(selection)),
                &mut grant,
            )
            .await?;
            return serde_json::to_value(grant).map_err(|_| TalosError::authorization_denied());
        }
        let fence = if desktop && self.consumer == ViewerConsumer::PersonalHttp {
            self.legacy_request_fence(actor)?
        } else {
            None
        };
        let result = talos_sdk::app_server::forward_computer_request(
            &self.client,
            &self.origin,
            actor,
            &call.computer_id,
            call.params,
            Duration::from_secs(60),
        )
        .await?;
        if desktop && self.consumer == ViewerConsumer::PersonalHttp {
            let mut grant: talos_types::DesktopViewGrant =
                serde_json::from_value(result).map_err(|_| TalosError::authorization_denied())?;
            self.retain_viewer(actor, PendingTarget::Legacy { fence }, &mut grant)
                .await?;
            return serde_json::to_value(grant).map_err(|_| TalosError::authorization_denied());
        }
        Ok(result)
    }

    fn legacy_request_fence(&self, actor: &Actor) -> TalosResult<Option<RequestFence>> {
        let Some(host) = &self.host else {
            return Ok(None);
        };
        let host = host
            .upgrade()
            .ok_or_else(TalosError::authorization_denied)?;
        Ok(Some(host.begin_computer_request(actor)?))
    }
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
pub(crate) use stream::personal_desktop_stream_handler;

#[cfg(test)]
#[path = "desktop_cloud_tests.rs"]
mod tests;
