//! HTTP client pools, connected peer checks and transport error classification.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, COOKIE};
use talos_types::computer_routes::{RouteFailureKind, RouteKind};

use super::{
    validate_request_credentials, RemoteHttpRequest, RemoteHttpResponse, RemoteRouteTransport,
    RemoteSseResponse, RemoteTransportRole, RouteError, SYSTEM_TOKEN_PREFIX,
};

/// Real `reqwest`-based transport with separate Control/Native and Alternate
/// pools, `redirect::Policy::none()`, no cookie store, and explicit timeouts.
pub struct ReqwestRouteTransport {
    control_client: reqwest::Client,
    direct_client: reqwest::Client,
    tunnel_client: reqwest::Client,
}

impl ReqwestRouteTransport {
    pub fn new(
        control_ca_pem: Option<&[u8]>,
        direct_ca_pem: Option<&[u8]>,
        tunnel_ca_pem: Option<&[u8]>,
        connect_timeout: Duration,
    ) -> Result<Self, RouteError> {
        let control_client = build_client(control_ca_pem, connect_timeout, false)?;
        let direct_client = build_client(direct_ca_pem, connect_timeout, true)?;
        let tunnel_client = build_client(tunnel_ca_pem, connect_timeout, false)?;
        Ok(Self {
            control_client,
            direct_client,
            tunnel_client,
        })
    }

    fn client_for(&self, role: RemoteTransportRole) -> &reqwest::Client {
        match role {
            RemoteTransportRole::Discovery
            | RemoteTransportRole::Control
            | RemoteTransportRole::NativeProduct => &self.control_client,
            RemoteTransportRole::AlternateChallenge {
                route_kind: RouteKind::Direct,
            }
            | RemoteTransportRole::AlternateSessionCreate {
                route_kind: RouteKind::Direct,
            }
            | RemoteTransportRole::AlternateProduct {
                route_kind: RouteKind::Direct,
            } => &self.direct_client,
            RemoteTransportRole::AlternateChallenge { .. }
            | RemoteTransportRole::AlternateSessionCreate { .. }
            | RemoteTransportRole::AlternateProduct { .. } => &self.tunnel_client,
        }
    }
}

fn build_client(
    ca_pem: Option<&[u8]>,
    connect_timeout: Duration,
    no_proxy: bool,
) -> Result<reqwest::Client, RouteError> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(connect_timeout)
        .use_rustls_tls();
    if no_proxy {
        builder = builder.no_proxy();
    }
    if let Some(pem) = ca_pem {
        builder = builder.tls_built_in_root_certs(false);
        let certs = reqwest::Certificate::from_pem_bundle(pem).map_err(|error| {
            RouteError::new(
                RouteFailureKind::TlsVerificationFailed,
                format!("Invalid TLS trust bundle: {error}"),
            )
        })?;
        for cert in certs {
            builder = builder.add_root_certificate(cert);
        }
    }
    builder.build().map_err(|error| {
        RouteError::new(
            RouteFailureKind::AmbiguousPlatformError,
            format!("Failed to build HTTP client: {error}"),
        )
    })
}

fn build_headers(headers: &BTreeMap<String, String>) -> Result<HeaderMap, RouteError> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                format!("Invalid HTTP header name: {name}"),
            )
        })?;
        if header_name == COOKIE {
            return Err(RouteError::new(
                RouteFailureKind::AccessDenied,
                "Cookies are forbidden on remote route requests.",
            ));
        }
        let header_value = HeaderValue::from_str(value).map_err(|_| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                format!("Invalid HTTP header value for {name}"),
            )
        })?;
        if header_name == AUTHORIZATION && value.contains(SYSTEM_TOKEN_PREFIX) {
            return Err(RouteError::new(
                RouteFailureKind::AccessDenied,
                "Local system credentials must never be sent over remote routes.",
            ));
        }
        map.insert(header_name, header_value);
    }
    Ok(map)
}

fn extract_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, value) in headers {
        if let Ok(s) = value.to_str() {
            out.insert(name.as_str().to_ascii_lowercase(), s.to_string());
        }
    }
    out
}

fn is_tls_error_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("tls")
        || lower.contains("certificate")
        || lower.contains("handshake")
        || lower.contains("invalid peer")
        || lower.contains("unknown issuer")
        || lower.contains("invalid dns name")
        || lower.contains("badcertificate")
        || lower.contains("rustls")
        || lower.contains("webpki")
        || lower.contains("x509")
        || lower.contains("ssl")
        || lower.contains("alert")
}

fn is_approved_private_unicast(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_unspecified()
                && !v4.is_broadcast()
                && !v4.is_multicast()
        }
        std::net::IpAddr::V6(v6) => {
            let is_unique_local = (v6.segments()[0] & 0xfe00) == 0xfc00;
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            is_unique_local
                && !is_link_local
                && v6.to_ipv4_mapped().is_none()
                && !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
        }
    }
}

fn is_direct_role(role: RemoteTransportRole) -> bool {
    matches!(
        role,
        RemoteTransportRole::AlternateChallenge {
            route_kind: RouteKind::Direct
        } | RemoteTransportRole::AlternateSessionCreate {
            route_kind: RouteKind::Direct
        } | RemoteTransportRole::AlternateProduct {
            route_kind: RouteKind::Direct
        }
    )
}

/// Prefer Direct IP literals when using the reqwest production transport so
/// unpinned DNS hostnames can never resolve or rebind to unsafe targets.
fn validate_direct_reqwest_target(
    url_str: &str,
    role: RemoteTransportRole,
) -> Result<(), RouteError> {
    if !is_direct_role(role) {
        return Ok(());
    }
    let reject = |msg: &str| {
        Err(RouteError::new(RouteFailureKind::OriginOrPeerMismatch, msg)
            .with_route_kind(RouteKind::Direct))
    };
    let Ok(parsed) = reqwest::Url::parse(url_str) else {
        return reject("Malformed Direct route URL.");
    };
    if parsed.scheme() != "https" {
        return reject("Direct reqwest transport requires https://.");
    }
    let Some(host) = parsed.host_str() else {
        return reject("Direct route URL missing host.");
    };
    let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() else {
        return reject("Direct reqwest transport requires an approved private-unicast IP literal.");
    };
    if !is_approved_private_unicast(ip) {
        return reject("Direct reqwest transport rejected non-private-unicast IP target.");
    }
    Ok(())
}

fn validate_direct_remote_addr(
    response: &reqwest::Response,
    role: RemoteTransportRole,
) -> Result<(), RouteError> {
    if !is_direct_role(role) {
        return Ok(());
    }
    if response
        .remote_addr()
        .is_some_and(|addr| is_approved_private_unicast(addr.ip()))
    {
        return Ok(());
    }
    Err(RouteError::new(
        RouteFailureKind::OriginOrPeerMismatch,
        "Direct connected peer IP is missing or not an approved private unicast address.",
    )
    .with_route_kind(RouteKind::Direct))
}

fn classify_reqwest_error(
    error: &reqwest::Error,
    role: RemoteTransportRole,
    post_response: bool,
) -> RouteError {
    let route_kind = match role {
        RemoteTransportRole::AlternateChallenge { route_kind }
        | RemoteTransportRole::AlternateSessionCreate { route_kind }
        | RemoteTransportRole::AlternateProduct { route_kind } => Some(route_kind),
        RemoteTransportRole::NativeProduct => Some(RouteKind::Native),
        RemoteTransportRole::Discovery | RemoteTransportRole::Control => None,
    };

    // Walk the full Error::source() chain so rustls and concrete std::io::ErrorKind
    // failures are never hidden behind reqwest's outer Display message.
    // The outer message includes the user-controlled URL, not the TLS cause.
    let mut saw_tls = false;
    let mut saw_timeout = error.is_timeout();
    let mut io_reachability: Option<RouteFailureKind> = None;

    let mut current: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(error);
    while let Some(source) = current {
        if is_tls_error_message(&source.to_string()) {
            saw_tls = true;
        }
        if let Some(io_err) = source.downcast_ref::<std::io::Error>() {
            if let Some(inner) = io_err.get_ref() {
                if is_tls_error_message(&inner.to_string()) {
                    saw_tls = true;
                }
            }
            match io_err.kind() {
                std::io::ErrorKind::TimedOut => saw_timeout = true,
                std::io::ErrorKind::ConnectionRefused => {
                    io_reachability.get_or_insert(RouteFailureKind::ConnectionRefused);
                }
                std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::HostUnreachable
                | std::io::ErrorKind::AddrNotAvailable => {
                    io_reachability.get_or_insert(RouteFailureKind::NoLocalRoute);
                }
                _ => {}
            }
        }
        current = source.source();
    }

    let kind = if saw_tls {
        RouteFailureKind::TlsVerificationFailed
    } else if error.is_redirect() {
        RouteFailureKind::RedirectRejected
    } else if post_response
        || (matches!(role, RemoteTransportRole::AlternateProduct { .. }) && !error.is_connect())
    {
        // Only connector failures prove that a product request was unsent.
        RouteFailureKind::AmbiguousPlatformError
    } else if saw_timeout {
        RouteFailureKind::ReachabilityTimeout
    } else if let Some(reachability) = io_reachability {
        reachability
    } else {
        // Fail closed on any unrecognized or ambiguous transport/connect error.
        RouteFailureKind::AmbiguousPlatformError
    };
    let mut err = RouteError::new(kind, format!("Remote HTTP transport error: {error}"));
    if let Some(rk) = route_kind {
        err = err.with_route_kind(rk);
    }
    err
}

impl ReqwestRouteTransport {
    pub(crate) fn control_client(&self) -> reqwest::Client {
        self.control_client.clone()
    }

    /// Preserve streaming responses and the same Direct peer and redirect policy
    /// as the buffered transport. Never copy headers from the original client.
    pub(crate) async fn send_prepared(
        &self,
        request: RemoteHttpRequest,
        timeout: Option<Duration>,
        upgrade_key: Option<&str>,
    ) -> Result<reqwest::Response, RouteError> {
        use reqwest::header;
        validate_request_credentials(&request, None)?;
        validate_direct_reqwest_target(&request.url, request.role)?;
        let client = self.client_for(request.role);
        let mut builder = client.request(request.method, &request.url);
        if let Some(timeout) = timeout {
            builder = builder.timeout(timeout);
        }
        if let Some(key) = upgrade_key {
            builder = builder
                .version(reqwest::Version::HTTP_11)
                .header(header::CONNECTION, "Upgrade")
                .header(header::UPGRADE, "websocket")
                .header(header::SEC_WEBSOCKET_VERSION, "13")
                .header(header::SEC_WEBSOCKET_KEY, key);
            if request.role == RemoteTransportRole::NativeProduct {
                let url = reqwest::Url::parse(&request.url).map_err(|_| {
                    RouteError::new(
                        RouteFailureKind::OriginOrPeerMismatch,
                        "Invalid desktop origin.",
                    )
                })?;
                builder = builder.header(header::ORIGIN, url.origin().ascii_serialization());
            }
        } else {
            builder = builder.headers(build_headers(&request.headers)?);
            if let Some(body) = request.body {
                builder = builder.body(body);
            }
        }
        let response = builder
            .send()
            .await
            .map_err(|error| classify_reqwest_error(&error, request.role, false))?;
        validate_direct_remote_addr(&response, request.role)?;
        if response.status().is_redirection() {
            return Err(RouteError::new(
                RouteFailureKind::RedirectRejected,
                "HTTP redirects are rejected on remote routes.",
            ));
        }
        Ok(response)
    }
}

#[async_trait]
impl RemoteRouteTransport for ReqwestRouteTransport {
    async fn send_json(
        &self,
        request: RemoteHttpRequest,
    ) -> Result<RemoteHttpResponse, RouteError> {
        validate_request_credentials(&request, None)?;
        validate_direct_reqwest_target(&request.url, request.role)?;
        let client = self.client_for(request.role);
        let headers = build_headers(&request.headers)?;
        let mut builder = client
            .request(request.method, &request.url)
            .headers(headers)
            .timeout(request.timeout);
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| classify_reqwest_error(&error, request.role, false))?;
        validate_direct_remote_addr(&response, request.role)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(RouteError::new(
                RouteFailureKind::RedirectRejected,
                format!("HTTP redirect ({status}) is rejected on remote routes."),
            ));
        }
        let response_headers = extract_headers(response.headers());
        let body = response
            .bytes()
            .await
            .map_err(|error| classify_reqwest_error(&error, request.role, true))?;
        Ok(RemoteHttpResponse {
            status: status.as_u16(),
            headers: response_headers,
            body,
        })
    }

    async fn open_sse(&self, request: RemoteHttpRequest) -> Result<RemoteSseResponse, RouteError> {
        validate_request_credentials(&request, None)?;
        validate_direct_reqwest_target(&request.url, request.role)?;
        let client = self.client_for(request.role);
        let headers = build_headers(&request.headers)?;
        // Bound only connect/header setup; never set total-body `.timeout()` on live SSE.
        let builder = client
            .request(request.method, &request.url)
            .headers(headers);
        let response = tokio::time::timeout(request.timeout, builder.send())
            .await
            .map_err(|_| {
                let mut err = RouteError::new(
                    RouteFailureKind::ReachabilityTimeout,
                    "Remote SSE connection timed out before receiving response headers.",
                );
                if let RemoteTransportRole::AlternateProduct { route_kind } = request.role {
                    err = err.with_route_kind(route_kind);
                }
                err
            })?
            .map_err(|error| classify_reqwest_error(&error, request.role, false))?;
        validate_direct_remote_addr(&response, request.role)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(RouteError::new(
                RouteFailureKind::RedirectRejected,
                format!("HTTP redirect ({status}) is rejected on remote SSE streams."),
            ));
        }
        let response_headers = extract_headers(response.headers());
        if !status.is_success() {
            let error_body = response.bytes().await.ok();
            return Ok(RemoteSseResponse {
                status: status.as_u16(),
                headers: response_headers,
                stream: Box::pin(futures_util::stream::empty()),
                error_body,
            });
        }
        let role = request.role;
        let stream = response
            .bytes_stream()
            .map(move |chunk| chunk.map_err(|error| classify_reqwest_error(&error, role, true)));
        Ok(RemoteSseResponse {
            status: status.as_u16(),
            headers: response_headers,
            stream: Box::pin(stream),
            error_body: None,
        })
    }
}
