//! SDK request serialization and response correlation; transport policy stays private.

use super::credentials::actor_credentials_for_method;
use super::{
    AppServerClient, PendingResponse, PendingResponses, SubscriptionStream,
    APP_SERVER_PLUGIN_REQUEST_TIMEOUT, APP_SERVER_REQUEST_TIMEOUT,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::Arc;
use talos_app_protocol::jsonrpc::{JsonRpcRequest, RequestId};
use talos_app_protocol::requests::{ActorCredentials, ClientRequestParams};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

struct PendingRequest {
    responses: PendingResponses,
    id: i32,
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        let mut pending = self.responses.lock().expect("app-server pending responses");
        if let Some(response) = pending.get_mut(&self.id) {
            if response.cleanup.is_some() {
                // A late acknowledgement still owns a server subscription. Retain only
                // its release context until stdout supplies the ID or closes.
                response.stream = None;
            } else {
                pending.remove(&self.id);
            }
        }
    }
}

impl AppServerClient {
    pub(super) async fn request_typed<P, T>(&mut self, method: &str, params: P) -> TalosResult<T>
    where
        P: serde::Serialize,
        T: DeserializeOwned,
    {
        let value = self.request_value(method, params).await?;
        serde_json::from_value(value).map_err(|error| {
            TalosError::internal_with_source(
                "App-server communication failed; technical details were withheld.",
                error,
            )
        })
    }

    pub(super) async fn request_value<P>(&mut self, method: &str, params: P) -> TalosResult<Value>
    where
        P: serde::Serialize,
    {
        if let Some(http) = &self.computer_http {
            return http.request(method, params).await;
        }
        self.request_stdio(method, params, None).await
    }

    pub(super) async fn request_stdio<P>(
        &mut self,
        method: &str,
        params: P,
        stream: Option<SubscriptionStream>,
    ) -> TalosResult<Value>
    where
        P: serde::Serialize,
    {
        let id = self.next_request_id();
        let params = serde_json::to_value(params).map_err(|error| {
            TalosError::internal_with_source(
                "App-server communication failed; technical details were withheld.",
                error,
            )
        })?;
        let mut request = JsonRpcRequest::new(RequestId::Number(id), method, Some(params));
        request.actor_credentials = self.actor_credentials_for_request(method);
        request.computer_id = self.computer_id.clone();
        let (tx, rx) = oneshot::channel();
        let cleanup = stream.as_ref().and(self.stdin.as_ref()).map(|stdin| {
            super::events::SubscriptionCleanup {
                stdin: Arc::downgrade(stdin),
                actor_credentials: request.actor_credentials.clone(),
                computer_id: request.computer_id.clone(),
            }
        });
        self.pending_responses
            .lock()
            .expect("app-server pending responses")
            .insert(
                id,
                PendingResponse {
                    sender: tx,
                    stream,
                    cleanup,
                },
            );
        let _pending = PendingRequest {
            responses: self.pending_responses.clone(),
            id,
        };
        if let Err(error) = self.write_json(&request).await {
            self.pending_responses
                .lock()
                .expect("app-server pending responses")
                .remove(&id);
            return Err(error);
        }
        let timeout = match method {
            "plugin/install" | "plugin/update" => APP_SERVER_PLUGIN_REQUEST_TIMEOUT,
            _ => APP_SERVER_REQUEST_TIMEOUT,
        };
        let response = match tokio::time::timeout(timeout, rx).await {
            Ok(response) => response,
            Err(_) => {
                return Err(TalosError::internal("app-server request timeout"));
            }
        };

        let result = response.map_err(|_| {
            TalosError::internal(
                "app-server response channel closed for request; technical details were withheld.",
            )
            .context(format!(
                "app-server response channel closed for request {id}"
            ))
        })?;
        match result {
            Err(error)
                if error.is_code(ErrorCode::Unauthenticated)
                    && self.use_cloud_session_cache
                    && self.actor_credentials.is_some()
                    && method != "auth/session/clear" =>
            {
                self.actor_credentials = None;
                Err(error.context("cached cloud session was rejected; sign in again"))
            }
            other => other,
        }
    }

    fn actor_credentials_for_request(&self, method: &str) -> Option<ActorCredentials> {
        actor_credentials_for_method(method, &self.actor_credentials)
    }

    fn next_request_id(&mut self) -> i32 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    pub(super) async fn write_json<T: serde::Serialize>(&mut self, value: &T) -> TalosResult<()> {
        let stdin = self
            .stdin
            .as_ref()
            .ok_or_else(|| TalosError::internal("app-server client is shut down"))?;
        write_frame(stdin, value).await
    }
}

/// Once a frame starts, finish the write even if its requesting future is cancelled.
pub(super) async fn write_frame(
    stdin: &Arc<tokio::sync::Mutex<tokio::process::ChildStdin>>,
    value: &impl serde::Serialize,
) -> TalosResult<()> {
    let mut line = serde_json::to_vec(value).map_err(|error| {
        TalosError::internal_with_source("Serialize app-server request.", error)
    })?;
    line.push(b'\n');
    let stdin = stdin.clone();
    tokio::spawn(async move {
        let mut writer = stdin.lock().await;
        writer.write_all(&line).await?;
        writer.flush().await
    })
    .await
    .map_err(|error| TalosError::internal_with_source("App-server request writer stopped.", error))?
    .map_err(|error| TalosError::internal_with_source("App-server request write failed.", error))
}

impl AppServerClient {
    /// Select a per-request product scope for the existing stdio transport.
    pub fn select_computer(&mut self, computer_id: Option<String>) {
        self.computer_id = computer_id;
    }

    /// Connect to one product through the account's Talos Server. The Server
    /// authenticates the target and routes personal products through its Relay.
    /// Use `connect_gateway` for a direct client without a Computer selection.
    pub fn connect_computer_http(
        endpoint: &str,
        access_token: String,
        computer_id: String,
        trusted_ca_pem: Option<&[u8]>,
    ) -> TalosResult<Self> {
        Self::connect_http(
            endpoint,
            access_token,
            Some(computer_id),
            trusted_ca_pem,
            super::HttpAuthMode::ExplicitUser,
        )
    }

    pub(crate) fn connect_http(
        endpoint: &str,
        access_token: String,
        computer_id: Option<String>,
        trusted_ca_pem: Option<&[u8]>,
        auth_mode: super::HttpAuthMode,
    ) -> TalosResult<Self> {
        let origin = reqwest::Url::parse(endpoint).map_err(|_| {
            TalosError::new(ErrorCode::InvalidRequest, "Expected a Gateway origin.")
        })?;
        if access_token.trim().is_empty()
            || reqwest::header::HeaderValue::from_str(&access_token).is_err()
        {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Invalid Gateway token.",
            ));
        }
        let client = gateway_http_client(&origin, trusted_ca_pem, computer_id.is_none())?;
        Ok(Self::from_http_client(
            client,
            origin,
            access_token,
            computer_id,
            auth_mode,
        ))
    }

    pub(super) fn from_http_client(
        client: reqwest::Client,
        origin: reqwest::Url,
        access_token: String,
        computer_id: Option<String>,
        auth_mode: super::HttpAuthMode,
    ) -> Self {
        let (_events_tx, events) = tokio::sync::mpsc::channel(1);
        let (_notifications_tx, notifications) = tokio::sync::mpsc::channel(1);
        Self {
            computer_http: Some(super::ComputerHttpTransport {
                routes: None,
                client,
                origin,
                auth_mode,
                computer_id,
                access_token,
                tasks: Default::default(),
            }),
            computer_id: None,
            ownership: super::AppServerOwnership::ExternalTransport,
            child: None,
            stdin: None,
            next_id: 1,
            pending_responses: Default::default(),
            subscription_senders: Default::default(),
            events,
            notifications,
            actor_credentials: None,
            use_cloud_session_cache: false,
        }
    }
}

pub(super) fn gateway_http_client(
    origin: &reqwest::Url,
    trusted_ca_pem: Option<&[u8]>,
    direct: bool,
) -> TalosResult<reqwest::Client> {
    let loopback = crate::connection::validate_origin(origin)?;
    let mut client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    if direct {
        client = client.connect_timeout(std::time::Duration::from_secs(5));
        if loopback {
            client = client.no_proxy();
        }
        if trusted_ca_pem.is_some() {
            client = client.use_rustls_tls().tls_built_in_root_certs(false);
        }
    }
    if let Some(pem) = trusted_ca_pem {
        for certificate in reqwest::Certificate::from_pem_bundle(pem).map_err(http_error)? {
            client = client.add_root_certificate(certificate);
        }
    }
    client.build().map_err(http_error)
}

impl super::ComputerHttpTransport {
    pub(super) fn require_user_auth(&self) -> TalosResult<()> {
        if self.auth_mode == super::HttpAuthMode::LocalSystem {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "This operation requires a user access token.",
            ));
        }
        Ok(())
    }

    pub(super) fn authorized(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let request = request.bearer_auth(&self.access_token);
        match &self.computer_id {
            Some(id) => request.header("x-talos-computer", id),
            None => request,
        }
    }

    pub(super) async fn send_authorized(
        &self,
        request: reqwest::RequestBuilder,
    ) -> TalosResult<reqwest::Response> {
        if let Some(routes) = &self.routes {
            return routes.send(request.build().map_err(http_error)?).await;
        }
        self.send_control(request).await
    }

    /// Only the central account endpoint may establish a fresh Server's cached identity.
    /// Retry GET once. A rejected mutation is always returned to its caller.
    pub(super) async fn send_control(
        &self,
        request: reqwest::RequestBuilder,
    ) -> TalosResult<reqwest::Response> {
        let request = request.build().map_err(http_error)?;
        let retry = (self.auth_mode == super::HttpAuthMode::ExplicitUser
            && request.method() == reqwest::Method::GET
            && request.url().path() != "/v1/user")
            .then(|| request.try_clone())
            .flatten();
        let response = self.client.execute(request).await.map_err(http_error)?;
        let Some(retry) = retry.filter(|_| response.status() == reqwest::StatusCode::UNAUTHORIZED)
        else {
            return Ok(response);
        };
        drop(response);
        let bootstrap = self
            .client
            .get(self.origin.join("v1/user").map_err(http_error)?)
            .bearer_auth(&self.access_token)
            .timeout(APP_SERVER_REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(http_error)?;
        let status = bootstrap.status();
        let data =
            super::response::decode_api_response(bootstrap.json().await.map_err(http_error)?)?;
        if !status.is_success() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Talos Server account bootstrap was rejected.",
            ));
        }
        let account: talos_types::UserCurrentResponse =
            serde_json::from_value(data).map_err(http_error)?;
        if account.user.user_id.trim().is_empty() || account.user.disabled {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Talos Server requires an active signed-in account.",
            ));
        }
        self.client.execute(retry).await.map_err(http_error)
    }

    async fn request<P: serde::Serialize>(&self, method: &str, params: P) -> TalosResult<Value> {
        let system = self.auth_mode == super::HttpAuthMode::LocalSystem;
        let params = serde_json::to_value(params).map_err(http_error)?;
        let request = talos_app_protocol::requests::ClientRequest::decode(method, Some(params))
            .map_err(super::response::map_app_server_error)?;
        if !system {
            if let Some(login) =
                super::login::login_request(&self.client, &self.origin, &request.params)?
            {
                return super::login::send_login(login).await;
            }
            if let Some(central) = self.central_request(&request.params)? {
                let response = self
                    .send_control(
                        central
                            .bearer_auth(&self.access_token)
                            .timeout(APP_SERVER_REQUEST_TIMEOUT),
                    )
                    .await?;
                return Self::decode_response(response).await;
            }
        }
        self.send_params(request.params).await
    }

    pub(super) async fn send_params(&self, mut params: ClientRequestParams) -> TalosResult<Value> {
        let system = self.auth_mode == super::HttpAuthMode::LocalSystem;
        let method = params.method();
        if let Some(id) = &self.computer_id {
            self.require_user_auth()?;
            params.bind_computer_target(id)?;
        }
        if self.routes.is_some() {
            use base64::Engine;
            let decode = |data: &str| {
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map(bytes::Bytes::from)
                    .map_err(|error| {
                        TalosError::from_source(
                            ErrorCode::InvalidRequest,
                            "Invalid upload data.",
                            error,
                        )
                    })
            };
            match &params {
                ClientRequestParams::FileUpload(upload) => {
                    let parts = super::files::encode_multipart(
                        &upload.request,
                        &decode(&upload.data_base64)?,
                        "file",
                    )?;
                    return self.post_multipart("v1/files", parts).await;
                }
                ClientRequestParams::ArtifactPublish(upload) => {
                    let parts = super::files::encode_multipart_artifact(
                        &upload.request,
                        &decode(&upload.data_base64)?,
                    )?;
                    return self.post_multipart("v1/artifacts", parts).await;
                }
                _ => {}
            }
        }
        let post = |path| {
            self.origin
                .join(path)
                .map(|url| self.client.post(url))
                .map_err(http_error)
        };
        let outgoing = match &params {
            ClientRequestParams::GitWorktreeManage(params) if system => {
                post("v1/git/worktree/manage")?.json(params)
            }
            _ if system => return Err(TalosError::authorization_denied()),
            ClientRequestParams::ComputerLocal(_) if self.routes.is_some() => self
                .client
                .get(self.origin.join("v1/computers/local").map_err(http_error)?),
            ClientRequestParams::DesktopOpen(params) => post("v1/desktop/open")?.json(params),
            params => post("v1/app/request")?.json(params),
        };
        let mut outgoing = self.authorized(outgoing);
        let idempotency_key = match &params {
            ClientRequestParams::TurnStart(start) => start.client_request_id.clone(),
            ClientRequestParams::TurnRetry(retry) => Some(format!(
                "retry_{}_{}",
                retry.client_message_id, retry.retry_of_message_id
            )),
            _ => None,
        };
        if let Some(key) = idempotency_key {
            outgoing = outgoing.header("Idempotency-Key", key);
        }
        // Only an explicit typed target selects a Computer on a direct Gateway.
        // A Session-only operation keeps its persisted binding.
        let target = params
            .computer_target()
            .filter(|id| *id != talos_types::LOCAL_COMPUTER_ID);
        if self.computer_id.is_none() {
            if let Some(id) = target {
                outgoing = outgoing.header("x-talos-computer", id);
            }
        }
        if params.is_file_transfer() {
            outgoing = outgoing.header("x-talos-file-transfer", "true");
        }
        let response = self
            .send_authorized(outgoing.timeout(
                if method.as_str().starts_with("plugin/")
                    || self.computer_id.is_some()
                    || target.is_some()
                {
                    APP_SERVER_PLUGIN_REQUEST_TIMEOUT
                } else {
                    APP_SERVER_REQUEST_TIMEOUT
                },
            ))
            .await?;
        Self::decode_response(response).await
    }

    /// Account and computer registry operations always terminate at the Server.
    pub(super) fn central_request(
        &self,
        params: &ClientRequestParams,
    ) -> TalosResult<Option<reqwest::RequestBuilder>> {
        use ClientRequestParams as P;
        let url = |path| self.origin.join(path).map_err(http_error);
        let computer = |id: &str, suffix: Option<&str>| {
            if id.trim().is_empty() || matches!(id, "." | "..") || id.contains(['/', '\\']) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Invalid Computer ID.",
                ));
            }
            let mut target = url("v1/computers")?;
            target
                .path_segments_mut()
                .map_err(|_| {
                    TalosError::new(ErrorCode::InvalidRequest, "Expected a Gateway origin.")
                })?
                .push(id)
                .extend(suffix);
            Ok(target)
        };
        let client = &self.client;
        Ok(Some(match params {
            P::AuthSessionRead(_) | P::AuthSessionClear(_) if self.routes.is_some() => {
                return Err(TalosError::authorization_denied());
            }
            P::AuthLogout(_) => client.post(url("v1/auth/logout")?),
            P::UserCurrent(_) => client.get(url("v1/user")?),
            P::ComputerLocal(_) if self.routes.is_some() => return Ok(None),
            P::ComputerLocal(_) => client.get(url("v1/computers/local")?),
            P::ComputerList(req) => client.get(url("v1/computers")?).query(req),
            P::ComputerCreate(req) => client.post(url("v1/computers")?).json(req),
            P::ComputerRead(req) => client.get(computer(&req.node_id, None)?),
            P::ComputerDelete(req) => client.delete(computer(&req.node_id, None)?),
            P::ComputerRename(req) => client
                .patch(computer(&req.node_id, Some("name"))?)
                .json(req),
            P::ComputerSetStatus(req) => client
                .put(computer(&req.node_id, Some("status"))?)
                .json(req),
            P::ComputerRotateCredential(req) => client
                .post(computer(&req.node_id, Some("credential"))?)
                .json(req),
            _ => return Ok(None),
        }))
    }

    pub(super) async fn publish_artifact(
        &self,
        request: talos_types::ArtifactPublishRequest,
        data: bytes::Bytes,
    ) -> TalosResult<talos_types::ArtifactPublishResponse> {
        self.post_multipart(
            "v1/artifacts",
            super::files::encode_multipart_artifact(&request, &data)?,
        )
        .await
    }

    pub(super) async fn post_multipart<T: DeserializeOwned>(
        &self,
        path: &str,
        (content_type, body): (String, bytes::Bytes),
    ) -> TalosResult<T> {
        let url = self.origin.join(path).map_err(http_error)?;
        let outgoing = self
            .authorized(self.client.post(url))
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .header("x-talos-file-transfer", "true")
            .body(body)
            .timeout(APP_SERVER_PLUGIN_REQUEST_TIMEOUT);
        let response = self.send_authorized(outgoing).await?;
        Self::decode_response(response).await
    }

    pub(super) async fn list_artifacts(
        &self,
        request: talos_types::ArtifactListRequest,
    ) -> TalosResult<talos_types::ArtifactListResponse> {
        self.require_user_auth()?;
        let mut url = self.origin.join("v1/artifacts").map_err(http_error)?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(file_id) = &request.file_id {
                pairs.append_pair("fileId", file_id);
            }
            if let Some(session_id) = &request.session_id {
                pairs.append_pair("sessionId", session_id);
            }
            if let Some(project_id) = &request.project_id {
                pairs.append_pair("projectId", project_id);
            }
            if request.without_project {
                pairs.append_pair("withoutProject", "true");
            }
            if let Some(cursor) = &request.cursor {
                pairs.append_pair("cursor", cursor);
            }
            if let Some(limit) = request.limit {
                pairs.append_pair("limit", &limit.to_string());
            }
        }
        if url.query().is_some_and(str::is_empty) {
            url.set_query(None);
        }
        let response = self
            .send_authorized(
                self.authorized(self.client.get(url))
                    .timeout(APP_SERVER_REQUEST_TIMEOUT),
            )
            .await?;
        Self::decode_response(response).await
    }

    pub(super) async fn read_file_content(
        &self,
        request: &talos_types::FileReadRequest,
    ) -> TalosResult<talos_types::FileContentResponse> {
        self.require_user_auth()?;
        if request.file_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "File ID is required.",
            ));
        }
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, "Expected a Gateway origin."))?
            .pop_if_empty()
            .push("v1")
            .push("files")
            .push(&request.file_id)
            .push("content");
        let response = self
            .send_authorized(
                self.authorized(self.client.get(url))
                    .header("x-talos-file-transfer", "true")
                    .timeout(APP_SERVER_PLUGIN_REQUEST_TIMEOUT),
            )
            .await?;
        Self::decode_response(response).await
    }

    pub(super) async fn decode_response<T: DeserializeOwned>(
        response: reqwest::Response,
    ) -> TalosResult<T> {
        let status = response.status();
        let data = super::response::decode_api_response(
            response.json::<Value>().await.map_err(http_error)?,
        )?;
        if !status.is_success() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Talos Server rejected the product request.",
            ));
        }
        serde_json::from_value(data).map_err(http_error)
    }
}

pub(super) fn http_error(error: impl std::error::Error + Send + Sync + 'static) -> TalosError {
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "Talos Server product API is unavailable.",
        error,
    )
}
