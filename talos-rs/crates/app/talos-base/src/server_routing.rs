//! Single-node Computer routing: local execution for this host, HTTP/SSE proxy via Connections for remote Computers.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use futures_util::StreamExt;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_gateway_http::{
    ProductRequestRouter, ProductRoute, ProductRouteFuture, SelectedComputer,
};

use crate::application_host::ApplicationHost;

const COMPUTER_HEADER: &str = "x-talos-computer";
const RETIRED_SOURCE_PEER_HEADER: &str = "x-talos-source-peer";

pub(crate) struct ServerComputerRouter {
    host: Arc<ApplicationHost>,
    proxy_client: Mutex<Option<CachedProxyClient>>,
}

struct CachedProxyClient {
    endpoint: String,
    trust: Option<[u8; 32]>,
    origin: url::Url,
    client: reqwest::Client,
}

impl ServerComputerRouter {
    pub(crate) fn new(host: Arc<ApplicationHost>) -> Self {
        Self {
            host,
            proxy_client: Mutex::new(None),
        }
    }

    pub(crate) fn assemble(
        server: talos_gateway_http::HttpServer,
        host: Arc<ApplicationHost>,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> talos_gateway_http::HttpServer {
        let _ = shutdown;
        server.with_computer_router(Arc::new(Self::new(host)))
    }

    async fn resolve_local_target(
        &self,
        actor: &talos_auth::Actor,
        target: &str,
    ) -> TalosResult<Option<bool>> {
        if target == talos_types::LOCAL_COMPUTER_ID {
            return Ok(Some(
                self.host.local_computer_for_client(actor).await?.is_some(),
            ));
        }
        if self.host.execution.is_none() {
            return Ok(None);
        }
        let lease_match = {
            let guard = self.host.connections_session.lock().await;
            guard.as_ref().and_then(|session| {
                session
                    .lease_updates()
                    .borrow()
                    .as_ref()
                    .filter(|lease| lease.auth.node_id == target)
                    .map(|lease| lease.owner_user_id == actor.user_id)
            })
        };
        if let Some(owned) = lease_match {
            return Ok(Some(owned));
        }
        let local_id = self.host.local_computer_id().await?;
        if local_id != target {
            return Ok(None);
        }
        if actor.auth_disabled {
            return Ok(Some(false));
        }
        if self.host.owns_local_computer(actor).await? {
            return Ok(Some(true));
        }
        if self
            .host
            .local_owner
            .read()
            .expect("local computer owner lock")
            .is_some()
        {
            return Ok(Some(false));
        }
        use talos_store::node::NodeStore;
        if let Some(record) = self.host.stores.nodes.get(&local_id).await? {
            return Ok(Some(
                record.owner_user_id.as_deref() == Some(actor.user_id.as_str()),
            ));
        }
        match self.host.resolve_computer(actor, target).await {
            Ok(_) => Ok(Some(true)),
            Err(error)
                if error.is_code(ErrorCode::ResourceNotFound)
                    || error.is_code(ErrorCode::PermissionDenied) =>
            {
                Ok(Some(false))
            }
            Err(error) => Err(error),
        }
    }

    fn proxy_client(&self) -> TalosResult<(url::Url, reqwest::Client)> {
        let endpoint = self.host.config.connections.base_url.trim();
        if endpoint.is_empty() {
            return Err(connections_unavailable());
        }
        let pem = talos_service::read_trusted_ca(
            self.host.config.connections.trusted_ca_file.as_deref(),
        )?;
        let trust = pem
            .as_deref()
            .map(talos_sdk::computer_routes::proof::sha256_bytes);
        let mut guard = self.proxy_client.lock().expect("proxy client lock");
        if let Some(cached) = guard.as_ref() {
            if cached.endpoint == endpoint && cached.trust == trust {
                return Ok((cached.origin.clone(), cached.client.clone()));
            }
        }
        let origin = parse_connections_origin(endpoint)?;
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30));
        if let Some(pem) = pem {
            let certs = reqwest::Certificate::from_pem_bundle(&pem).map_err(|error| {
                TalosError::from_source(
                    ErrorCode::ServiceUnavailable,
                    "Connection TLS CA bundle is invalid.",
                    error,
                )
            })?;
            if certs.is_empty() {
                return Err(connections_unavailable());
            }
            builder = builder.tls_built_in_root_certs(false);
            for cert in certs {
                builder = builder.add_root_certificate(cert);
            }
        }
        let client = builder.build().map_err(|error| {
            TalosError::internal_with_source("Configure Connections proxy client.", error)
        })?;
        *guard = Some(CachedProxyClient {
            endpoint: endpoint.to_owned(),
            trust,
            origin: origin.clone(),
            client: client.clone(),
        });
        Ok((origin, client))
    }

    async fn ensure_remote_ownership(
        &self,
        actor: &talos_auth::Actor,
        token: &str,
        target: &str,
    ) -> TalosResult<()> {
        match self.host.computer_directory.read(&actor.user_id, target) {
            Ok(node) => {
                if node.owner_user_id.as_deref() == Some(actor.user_id.as_str()) {
                    return Ok(());
                }
                return Err(not_found());
            }
            Err(error) if error.is_code(ErrorCode::ResourceExpired) => {
                return Err(not_found());
            }
            Err(_) => {}
        }
        let client = self
            .host
            .connections_client()
            .map_err(map_connections_setup_error)?;
        let node = match client.get_computer(token, target).await {
            Ok(node) => node,
            Err(error)
                if error.is_code(ErrorCode::ResourceNotFound)
                    || error.is_code(ErrorCode::PermissionDenied) =>
            {
                return Err(not_found());
            }
            Err(error) => return Err(error),
        };
        if node.owner_user_id.as_deref() != Some(actor.user_id.as_str()) {
            return Err(not_found());
        }
        Ok(())
    }

    async fn proxy_to_connections(
        &self,
        actor: &talos_auth::Actor,
        target: String,
        request: Request,
    ) -> TalosResult<Response> {
        if actor.auth_disabled {
            return Err(not_found());
        }
        let token = bearer_token(actor, request.headers()).ok_or_else(|| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Sign in before accessing a remote Computer.",
            )
        })?;
        let (origin, client) = self.proxy_client()?;
        self.ensure_remote_ownership(actor, token, &target).await?;

        let (parts, body) = request.into_parts();
        let target_url = build_upstream_url(&origin, parts.uri.path(), parts.uri.query())?;
        let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
            .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, "Unsupported HTTP method."))?;
        let mut upstream_req = client.request(method.clone(), target_url);

        for (name, value) in &parts.headers {
            if should_skip_request_header(name) {
                continue;
            }

            if let Ok(req_name) = reqwest::header::HeaderName::from_bytes(name.as_str().as_bytes())
            {
                if let Ok(req_val) = reqwest::header::HeaderValue::from_bytes(value.as_bytes()) {
                    upstream_req = upstream_req.header(req_name, req_val);
                }
            }
        }
        // Keep caller-signed Native headers intact. Only Connections can verify
        // them or accept an unsigned legacy request. Never mint a proof from
        // this shared Server's enrollment on behalf of a remote caller.
        upstream_req = upstream_req
            .bearer_auth(token)
            .header(COMPUTER_HEADER, &target);

        let skip_body = matches!(
            method,
            reqwest::Method::GET | reqwest::Method::HEAD | reqwest::Method::DELETE
        ) && !parts.headers.contains_key(header::CONTENT_LENGTH)
            && !parts.headers.contains_key(header::TRANSFER_ENCODING);
        if !skip_body {
            upstream_req = upstream_req.body(reqwest::Body::wrap_stream(body.into_data_stream()));
        }

        let upstream = upstream_req.send().await.map_err(proxy_transport_error)?;
        let status = StatusCode::from_u16(upstream.status().as_u16()).map_err(|error| {
            TalosError::internal_with_source("Invalid upstream HTTP status code.", error)
        })?;
        let mut builder = Response::builder().status(status);
        if let Some(headers) = builder.headers_mut() {
            for (name, value) in upstream.headers() {
                if let Ok(axum_name) = HeaderName::from_bytes(name.as_str().as_bytes()) {
                    if is_hop_by_hop_header(&axum_name) {
                        continue;
                    }
                    if let Ok(axum_val) = HeaderValue::from_bytes(value.as_bytes()) {
                        headers.append(axum_name, axum_val);
                    }
                }
            }
        }
        let stream = upstream
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        builder
            .body(Body::from_stream(stream))
            .map_err(|error| TalosError::internal_with_source("Build proxy HTTP response.", error))
    }
}

impl ProductRequestRouter for ServerComputerRouter {
    fn preview<'a>(&'a self, computer_id: String, request: Request) -> ProductRouteFuture<'a> {
        Box::pin(async move {
            let _ = (computer_id, request);
            Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Personal preview relay is not assembled.",
            ))
        })
    }

    fn route<'a>(
        &'a self,
        actor: talos_auth::Actor,
        computer_id: String,
        mut request: Request,
    ) -> ProductRouteFuture<'a> {
        Box::pin(async move {
            if let Some(owned) = self.resolve_local_target(&actor, &computer_id).await? {
                if !owned {
                    return Err(if computer_id == talos_types::LOCAL_COMPUTER_ID {
                        TalosError::new(
                            ErrorCode::PermissionDenied,
                            "This account does not own the management host's Computer.",
                        )
                    } else {
                        not_found()
                    });
                }
                request.extensions_mut().insert(SelectedComputer {
                    computer_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    requested_alias: Some(computer_id),
                });
                return Ok(ProductRoute::Local(request));
            }
            let response = self
                .proxy_to_connections(&actor, computer_id, request)
                .await?;
            Ok(ProductRoute::Remote(response))
        })
    }
}

fn bearer_token<'a>(actor: &'a talos_auth::Actor, headers: &HeaderMap) -> Option<&'a str> {
    use talos_sdk::computer_routes::{HEADER_ROUTE_SESSION_TOKEN, SYSTEM_TOKEN_PREFIX};
    // Host session credentials never belong on Control. A delegated identity
    // without a verified user token cannot supply one through a second header.
    let token = actor.access_token.as_deref()?.trim();
    if token.is_empty()
        || token.starts_with(SYSTEM_TOKEN_PREFIX)
        || headers.contains_key(HEADER_ROUTE_SESSION_TOKEN)
    {
        return None;
    }
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    if let Some(value) = values.next() {
        let (scheme, bearer) = value.to_str().ok()?.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("Bearer") || bearer != token || values.next().is_some() {
            return None;
        }
    }
    Some(token)
}

fn parse_connections_origin(endpoint: &str) -> TalosResult<url::Url> {
    let origin = url::Url::parse(endpoint).map_err(|_| connections_unavailable())?;
    let host = origin.host_str().ok_or_else(connections_unavailable)?;
    let loopback = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if (origin.scheme() != "https" && !(origin.scheme() == "http" && loopback))
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
    {
        return Err(connections_unavailable());
    }
    Ok(origin)
}

fn build_upstream_url(origin: &url::Url, path: &str, query: Option<&str>) -> TalosResult<url::Url> {
    let mut url = origin.clone();
    let base_path = origin.path().trim_end_matches('/');
    let rel_path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    url.set_path(&format!("{base_path}{rel_path}"));
    url.set_query(query);
    Ok(url)
}

fn should_skip_request_header(name: &HeaderName) -> bool {
    is_hop_by_hop_header(name)
        || *name == header::AUTHORIZATION
        || *name == header::HOST
        || *name == header::CONTENT_LENGTH
        || name.as_str() == COMPUTER_HEADER
        || name.as_str() == RETIRED_SOURCE_PEER_HEADER
}

fn is_hop_by_hop_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn map_connections_setup_error(error: TalosError) -> TalosError {
    if error.is_code(ErrorCode::InvalidRequest) {
        connections_unavailable()
    } else {
        error
    }
}

fn proxy_transport_error(error: reqwest::Error) -> TalosError {
    TalosError::from_source(
        if error.is_timeout() {
            ErrorCode::Timeout
        } else {
            ErrorCode::ServiceUnavailable
        },
        "Talos Connections proxy request failed.",
        error.without_url(),
    )
}

fn connections_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Talos Connections is unavailable.",
    )
}

fn not_found() -> TalosError {
    TalosError::new(ErrorCode::ResourceNotFound, "Agent node not found")
}

#[cfg(test)]
#[path = "server_routing_tests.rs"]
mod tests;
