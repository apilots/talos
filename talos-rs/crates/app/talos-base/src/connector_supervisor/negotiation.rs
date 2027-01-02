//! Same-origin `/v1/capabilities` negotiation, pinned capability enforcement
//! and `TALOS_CONNECTIONS_ROUTES_PILOT` opt-in gating for Host startup and
//! reconnects.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{
    negotiate_computer_routes, ClientNegotiationPolicy, ComputerRouteCapabilities,
    NegotiatedRouteMode, PublicForwarderKind,
};
use talos_types::ApiResponse;

use crate::connections_session::RelayTlsTrust;

/// Environment flag enabling opt-in Computer routes capability negotiation on the Host.
/// Matches the service-side pilot flag. When unset or not `"1"`, P9 default behavior is preserved.
pub const TALOS_CONNECTIONS_ROUTES_PILOT_ENV: &str = "TALOS_CONNECTIONS_ROUTES_PILOT";

const CAPABILITIES_TIMEOUT: Duration = Duration::from_secs(10);

/// Returns `true` when `TALOS_CONNECTIONS_ROUTES_PILOT=1` is set in the environment.
pub fn routes_pilot_enabled() -> bool {
    std::env::var(TALOS_CONNECTIONS_ROUTES_PILOT_ENV)
        .ok()
        .as_deref()
        .map(str::trim)
        == Some("1")
}

/// Shared pinned negotiation slot scoped to a single live Host registration.
pub type PinnedRouteModeSlot = Arc<Mutex<Option<NegotiatedRouteMode>>>;

/// Startup and reconnect capability guard injected into `relay_host` when pilot mode is active.
#[derive(Clone)]
pub struct PinnedCapabilityGuard {
    pub policy: ClientNegotiationPolicy,
    pub pinned: PinnedRouteModeSlot,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NegotiatedServerCapabilities {
    relay: bool,
    #[serde(default)]
    computer_routes: Option<ComputerRouteCapabilities>,
}

/// Whether a capability discovery failure is transient and eligible for
/// supervised recovery. Invalid trust settings, TLS verification failures,
/// redirects, malformed capabilities, auth rejections and pinned-mode conflicts
/// are non-transient and must fail closed.
pub fn is_transient_discovery_error(error: &TalosError) -> bool {
    matches!(
        error.error_code(),
        ErrorCode::ServiceUnavailable | ErrorCode::Timeout | ErrorCode::UsageLimitExceeded
    )
}

/// Whether the negotiated deployment mode permits opening a Native product WSS.
///
/// Preserves P9 (`LegacyNative`) and route-aware `Native`, while disabling all
/// native WSS attempts in `Cloudflare` and `Standalone` modes.
pub fn native_wss_allowed(mode: &NegotiatedRouteMode) -> bool {
    match mode {
        NegotiatedRouteMode::LegacyNative => true,
        NegotiatedRouteMode::RouteAware {
            public_forwarder: PublicForwarderKind::Native,
            ..
        } => true,
        NegotiatedRouteMode::RouteAware {
            public_forwarder: PublicForwarderKind::Cloudflare,
            ..
        }
        | NegotiatedRouteMode::Standalone => false,
    }
}

/// Validate a validated HTTPS (or explicit loopback HTTP) Connections origin.
pub(crate) fn validated_origin(endpoint: &str) -> TalosResult<String> {
    let endpoint = reqwest::Url::parse(endpoint).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Product relay endpoint is invalid.",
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
            "Product relay requires HTTPS, except for explicit local loopback development.",
        ));
    }
    Ok(endpoint.as_str().trim_end_matches('/').to_owned())
}

/// Negotiate same-origin deployment capabilities from `GET /v1/capabilities`.
///
/// Fails closed on transport errors, non-2xx responses, malformed envelopes,
/// conflicting capability combinations or incompatible protocol versions.
pub async fn negotiate_same_origin_capabilities(
    endpoint: &str,
    trust: &RelayTlsTrust,
    policy: &ClientNegotiationPolicy,
) -> TalosResult<NegotiatedRouteMode> {
    let origin = validated_origin(endpoint)?;
    let http = capabilities_http_client(trust)?;
    let url = format!("{origin}/v1/capabilities");
    let response = tokio::time::timeout(CAPABILITIES_TIMEOUT, http.get(url).send())
        .await
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::Timeout,
                "Connections capability negotiation timed out.",
                error,
            )
        })?
        .map_err(classify_discovery_transport_error)?;
    let status = response.status();
    let bytes = tokio::time::timeout(CAPABILITIES_TIMEOUT, response.bytes())
        .await
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::Timeout,
                "Connections capability response timed out.",
                error,
            )
        })?
        .map_err(classify_discovery_transport_error)?;
    if !status.is_success() {
        let code = if status.is_redirection() {
            ErrorCode::InvalidRequest
        } else if status == reqwest::StatusCode::UNAUTHORIZED {
            ErrorCode::Unauthenticated
        } else if status == reqwest::StatusCode::FORBIDDEN {
            ErrorCode::PermissionDenied
        } else if status == reqwest::StatusCode::REQUEST_TIMEOUT {
            ErrorCode::Timeout
        } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            ErrorCode::UsageLimitExceeded
        } else if status.is_server_error() {
            ErrorCode::ServiceUnavailable
        } else {
            ErrorCode::InvalidRequest
        };
        return Err(TalosError::new(
            code,
            format!(
                "Connections capabilities returned HTTP {}.",
                status.as_u16()
            ),
        ));
    }
    let caps = match serde_json::from_slice::<ApiResponse<NegotiatedServerCapabilities>>(&bytes) {
        Ok(ApiResponse::Success { data }) => data,
        Ok(ApiResponse::Error { error }) => return Err(error.into()),
        Err(error) => {
            return Err(TalosError::from_source(
                ErrorCode::InvalidRequest,
                "Connections capabilities response is invalid.",
                error,
            ));
        }
    };
    negotiate_computer_routes(caps.relay, caps.computer_routes.as_ref(), policy).map_err(|error| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            format!("Connections capability negotiation rejected: {error}"),
        )
    })
}

/// Negotiate same-origin capabilities and enforce pinned capability invariants
/// across startup and reconnects.
///
/// Once `RouteAware` negotiation succeeds, a subsequent loss of `computerRoutes`
/// support or a change of `public_forwarder` fails closed rather than silently
/// downgrading or switching forwarders.
pub async fn negotiate_and_pin_capabilities(
    endpoint: &str,
    trust: &RelayTlsTrust,
    policy: &ClientNegotiationPolicy,
    pinned: &PinnedRouteModeSlot,
) -> TalosResult<NegotiatedRouteMode> {
    let negotiated = negotiate_same_origin_capabilities(endpoint, trust, policy).await?;
    enforce_pinned_mode(pinned, negotiated)
}

/// Enforce pinned capability monotonicity against a newly negotiated mode.
pub fn enforce_pinned_mode(
    pinned: &PinnedRouteModeSlot,
    negotiated: NegotiatedRouteMode,
) -> TalosResult<NegotiatedRouteMode> {
    let mut guard = pinned.lock().expect("pinned route mode lock");
    match guard.as_ref() {
        None => {
            *guard = Some(negotiated.clone());
            Ok(negotiated)
        }
        Some(NegotiatedRouteMode::RouteAware {
            public_forwarder: pinned_forwarder,
            ..
        }) => match &negotiated {
            NegotiatedRouteMode::RouteAware {
                public_forwarder, ..
            } if public_forwarder == pinned_forwarder => {
                *guard = Some(negotiated.clone());
                Ok(negotiated)
            }
            NegotiatedRouteMode::RouteAware {
                public_forwarder, ..
            } => Err(TalosError::new(
                ErrorCode::Conflict,
                format!(
                    "Pinned deployment forwarder changed from {pinned_forwarder:?} to {public_forwarder:?}."
                ),
            )),
            NegotiatedRouteMode::LegacyNative | NegotiatedRouteMode::Standalone => {
                Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Pinned computerRoutes capability was lost after successful negotiation.",
                ))
            }
        },
        Some(NegotiatedRouteMode::LegacyNative) => match &negotiated {
            NegotiatedRouteMode::LegacyNative => Ok(negotiated),
            NegotiatedRouteMode::RouteAware {
                public_forwarder: PublicForwarderKind::Native,
                ..
            } => {
                *guard = Some(negotiated.clone());
                Ok(negotiated)
            }
            NegotiatedRouteMode::RouteAware {
                public_forwarder: PublicForwarderKind::Cloudflare,
                ..
            }
            | NegotiatedRouteMode::Standalone => Err(TalosError::new(
                ErrorCode::Conflict,
                "Pinned LegacyNative deployment switched to a non-Native mode.",
            )),
        },
        Some(NegotiatedRouteMode::Standalone) => Err(TalosError::new(
            ErrorCode::Conflict,
            "Pinned Standalone deployment does not permit remote product relay.",
        )),
    }
}

fn capabilities_http_client(trust: &RelayTlsTrust) -> TalosResult<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .http1_only()
        .connect_timeout(CAPABILITIES_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(pem) = trust.ca_pem() {
        let certificates =
            reqwest::Certificate::from_pem_bundle(pem.as_bytes()).map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Product relay CA is invalid.",
                    error,
                )
            })?;
        if certificates.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Product relay CA contains no certificates.",
            ));
        }
        builder = builder.tls_built_in_root_certs(false);
        for certificate in certificates {
            builder = builder.add_root_certificate(certificate);
        }
    }
    builder.build().map_err(|error| {
        TalosError::internal_with_source("Configure capability HTTP client.", error)
    })
}

fn classify_discovery_transport_error(error: reqwest::Error) -> TalosError {
    let sanitized = error.without_url();
    if is_tls_verification_error(&sanitized) {
        return TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Connections capability TLS verification failed.",
            sanitized,
        );
    }
    if sanitized.is_redirect() {
        return TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Connections capability negotiation rejected an HTTP redirect.",
            sanitized,
        );
    }
    if sanitized.is_timeout() {
        return TalosError::from_source(
            ErrorCode::Timeout,
            "Connections capability negotiation timed out.",
            sanitized,
        );
    }
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "Connections capability negotiation failed.",
        sanitized,
    )
}

fn is_tls_verification_error(error: &reqwest::Error) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(error);
    while let Some(source) = current {
        if source.is::<rustls::Error>() || looks_like_tls_error(&source.to_string()) {
            return true;
        }
        if let Some(io_err) = source.downcast_ref::<std::io::Error>() {
            if let Some(inner) = io_err.get_ref() {
                if inner.is::<rustls::Error>() || looks_like_tls_error(&inner.to_string()) {
                    return true;
                }
            }
        }
        current = source.source();
    }
    false
}

fn looks_like_tls_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("certificate")
        || lower.contains("invalid peer")
        || lower.contains("unknown issuer")
        || lower.contains("badsignature")
        || lower.contains("handshake failure")
        || lower.contains("tls")
        || lower.contains("webpki")
}
