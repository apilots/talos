//! Transport, credential boundary, and injected platform trust/proof traits
//! for feat-075 Computer routes.

mod reqwest_transport;

pub use reqwest_transport::ReqwestRouteTransport;

use std::collections::BTreeMap;
use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::Stream;
use reqwest::{Method, StatusCode};
use talos_error::{ErrorCode, TalosError};
use talos_types::computer_routes::{
    RouteContractError, RouteFailure, RouteFailureKind, RouteKind, RouteSessionChallengeRequest,
    RouteSessionChallengeResponse,
};

pub const HEADER_COMPUTER_TARGET: &str = "x-talos-computer";
pub const HEADER_DEVICE_KEY_ID: &str = "x-talos-device-key";
pub const HEADER_NEGOTIATED_NATIVE_FALLBACK: &str = "x-talos-route-fallback";
pub const HEADER_ROUTE_DRAINING: &str = "x-talos-route-draining";
pub const HEADER_ROUTE_SESSION_TOKEN: &str = "x-talos-route-session";
pub const HEADER_ROUTE_DEVICE_PROOF: &str = "x-talos-device-proof";
pub const SYSTEM_TOKEN_PREFIX: &str = "talos_sys_";

/// Typed SDK route error preserving `RouteFailureKind` classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteError {
    pub kind: RouteFailureKind,
    pub message: String,
    pub route_kind: Option<RouteKind>,
    pub retry_after_ms: Option<u64>,
    pub api_code: Option<ErrorCode>,
    route_draining: bool,
}

impl RouteError {
    pub fn new(kind: RouteFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            route_kind: None,
            retry_after_ms: None,
            api_code: None,
            route_draining: false,
        }
    }

    pub fn with_route_kind(mut self, route_kind: RouteKind) -> Self {
        self.route_kind = Some(route_kind);
        self
    }

    pub fn with_retry_after_ms(mut self, retry_after_ms: u64) -> Self {
        self.retry_after_ms = Some(retry_after_ms);
        self
    }

    pub fn with_api_code(mut self, code: ErrorCode) -> Self {
        self.api_code = Some(code);
        self
    }

    pub fn with_route_draining(mut self) -> Self {
        self.route_draining = true;
        self
    }

    pub fn is_route_draining(&self) -> bool {
        self.route_draining
    }

    pub fn to_wire_failure(&self) -> RouteFailure {
        RouteFailure {
            kind: self.kind,
            message: self.message.clone(),
            route_kind: self.route_kind,
            retry_after_ms: self.retry_after_ms,
        }
    }
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for RouteError {}

impl From<RouteContractError> for RouteError {
    fn from(error: RouteContractError) -> Self {
        Self::new(error.failure_kind(), error.to_string())
    }
}

impl From<RouteError> for TalosError {
    fn from(error: RouteError) -> Self {
        let code = error.api_code.unwrap_or(match error.kind {
            RouteFailureKind::Unauthenticated | RouteFailureKind::FreshnessExpired => {
                ErrorCode::Unauthenticated
            }
            RouteFailureKind::AccessDenied
            | RouteFailureKind::AccessRevoked
            | RouteFailureKind::GrantInvalidOrConsumed
            | RouteFailureKind::OperationNotAllowed
            | RouteFailureKind::UpgradeRequired => ErrorCode::PermissionDenied,
            RouteFailureKind::ConflictingRouteMode | RouteFailureKind::StaleAuthorityEpoch => {
                ErrorCode::Conflict
            }
            RouteFailureKind::MalformedDiscovery
            | RouteFailureKind::IncompatibleProtocolVersion
            | RouteFailureKind::OriginOrPeerMismatch
            | RouteFailureKind::HostProofInvalid
            | RouteFailureKind::TlsVerificationFailed
            | RouteFailureKind::RedirectRejected => ErrorCode::InvalidRequest,
            _ => ErrorCode::ServiceUnavailable,
        });
        TalosError::new(code, error.message)
    }
}

/// Logical role of an HTTP request, used to enforce strict credential boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteTransportRole {
    /// `GET /v1/capabilities` at fixed Control origin; no credentials.
    Discovery,
    /// Authenticated Control plane API at fixed Control origin; Cloud bearer only.
    Control,
    /// Native product forwarding at fixed Control origin; Cloud bearer + `x-talos-computer`.
    NativeProduct,
    /// Credential-free Host challenge at Direct or Tunnel origin.
    AlternateChallenge { route_kind: RouteKind },
    /// Grant redemption / session setup at Direct or Tunnel origin; no Cloud bearer.
    AlternateSessionCreate { route_kind: RouteKind },
    /// Scoped pilot product request at Direct or Tunnel origin; session token + device proof only.
    AlternateProduct { route_kind: RouteKind },
}

#[derive(Debug, Clone)]
pub struct RemoteHttpRequest {
    pub role: RemoteTransportRole,
    pub method: Method,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct RemoteHttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Bytes,
}

pub type RemoteSseByteStream =
    Pin<Box<dyn Stream<Item = Result<Bytes, RouteError>> + Send + 'static>>;

pub struct RemoteSseResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub stream: RemoteSseByteStream,
    pub error_body: Option<Bytes>,
}

/// Input for signing a device proof during `POST /v1/route-sessions`.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionProofInput {
    pub challenge_id: String,
    pub client_nonce: String,
    pub grant_id: String,
    pub grant_token: String,
    pub device_key_id: String,
    pub intended_origin: String,
    pub computer_id: String,
    pub host_incarnation: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub binding_revision: u64,
    pub target_session_id: String,
    pub requested_operations: Vec<talos_types::computer_routes::RouteOperation>,
}

impl std::fmt::Debug for SessionProofInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionProofInput")
            .field("challenge_id", &self.challenge_id)
            .field("client_nonce", &self.client_nonce)
            .field("grant_id", &self.grant_id)
            .field("grant_token", &"[REDACTED]")
            .field("device_key_id", &self.device_key_id)
            .field("intended_origin", &self.intended_origin)
            .field("computer_id", &self.computer_id)
            .field("host_incarnation", &self.host_incarnation)
            .field("route_id", &self.route_id)
            .field("route_kind", &self.route_kind)
            .field("binding_revision", &self.binding_revision)
            .field("target_session_id", &self.target_session_id)
            .field("requested_operations", &self.requested_operations)
            .finish()
    }
}

/// Input for signing a per-request device proof on Direct/Tunnel product calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestProofInput {
    pub method: String,
    pub origin: String,
    pub request_path: String,
    pub url: String,
    pub route_session_id: String,
    pub device_key_id: String,
    pub computer_id: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub operation: talos_types::computer_routes::RouteOperation,
    pub target_session_id: String,
}

/// Injected platform trust, LAN eligibility, Host proof verification, and device
/// proof signing boundary.
#[async_trait]
pub trait RemotePlatformAdapter: Send + Sync {
    /// Verify OS local-network permission, interface eligibility, and platform
    /// peer-check support before sending a Direct probe.
    async fn check_lan_eligibility(&self, origin: &str) -> Result<(), RouteFailureKind>;

    /// Verify the Host's nonce-bound challenge proof, TLS/peer identity, and
    /// `host_key_ref` binding.
    async fn verify_host_challenge(
        &self,
        request: &RouteSessionChallengeRequest,
        response: &RouteSessionChallengeResponse,
        expected_host_key_ref: &str,
        route_kind: RouteKind,
        now_secs: i64,
    ) -> Result<(), RouteFailureKind>;

    /// Sign a device proof for `POST /v1/route-sessions`.
    async fn sign_session_proof(
        &self,
        input: &SessionProofInput,
    ) -> Result<String, RouteFailureKind>;

    /// Sign a per-request device proof after final URL and query/cursor selection.
    async fn sign_request_proof(
        &self,
        input: &RequestProofInput,
    ) -> Result<String, RouteFailureKind>;
}

/// Fail-closed default platform adapter when no platform verifier/signer is supplied.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultFailClosedPlatformAdapter;

#[async_trait]
impl RemotePlatformAdapter for DefaultFailClosedPlatformAdapter {
    async fn check_lan_eligibility(&self, _origin: &str) -> Result<(), RouteFailureKind> {
        Err(RouteFailureKind::PlatformVerificationUnavailable)
    }

    async fn verify_host_challenge(
        &self,
        _request: &RouteSessionChallengeRequest,
        _response: &RouteSessionChallengeResponse,
        _expected_host_key_ref: &str,
        _route_kind: RouteKind,
        _now_secs: i64,
    ) -> Result<(), RouteFailureKind> {
        Err(RouteFailureKind::PlatformVerificationUnavailable)
    }

    async fn sign_session_proof(
        &self,
        _input: &SessionProofInput,
    ) -> Result<String, RouteFailureKind> {
        Err(RouteFailureKind::PlatformVerificationUnavailable)
    }

    async fn sign_request_proof(
        &self,
        _input: &RequestProofInput,
    ) -> Result<String, RouteFailureKind> {
        Err(RouteFailureKind::PlatformVerificationUnavailable)
    }
}

/// Abstract HTTP + SSE transport for Control, Native, Direct, and Tunnel calls.
/// Production uses [`ReqwestRouteTransport`]; tests can inject a recording transport.
#[async_trait]
pub trait RemoteRouteTransport: Send + Sync {
    async fn send_json(&self, request: RemoteHttpRequest)
        -> Result<RemoteHttpResponse, RouteError>;

    async fn open_sse(&self, request: RemoteHttpRequest) -> Result<RemoteSseResponse, RouteError>;
}

/// Enforce strict credential separation and no-local-secret invariants before any send.
pub fn validate_request_credentials(
    request: &RemoteHttpRequest,
    cloud_token: Option<&str>,
) -> Result<(), RouteError> {
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        if value.contains(SYSTEM_TOKEN_PREFIX) {
            return Err(RouteError::new(
                RouteFailureKind::AccessDenied,
                "Local system credentials must never be forwarded to a remote endpoint.",
            ));
        }
        if lower == "cookie" {
            return Err(RouteError::new(
                RouteFailureKind::AccessDenied,
                "Ambient cookies are forbidden on remote route requests.",
            ));
        }
        match request.role {
            RemoteTransportRole::Discovery => {
                if lower == "authorization"
                    || lower == HEADER_COMPUTER_TARGET
                    || lower == HEADER_NEGOTIATED_NATIVE_FALLBACK
                    || lower == HEADER_DEVICE_KEY_ID
                    || lower == HEADER_ROUTE_SESSION_TOKEN
                    || lower == HEADER_ROUTE_DEVICE_PROOF
                {
                    return Err(RouteError::new(
                        RouteFailureKind::AccessDenied,
                        "Discovery requests must not carry bearer, target, or route headers.",
                    ));
                }
            }
            RemoteTransportRole::Control => {
                if lower == HEADER_COMPUTER_TARGET
                    || lower == HEADER_NEGOTIATED_NATIVE_FALLBACK
                    || lower == HEADER_ROUTE_SESSION_TOKEN
                    || (lower == HEADER_ROUTE_DEVICE_PROOF && !signed_demand_target(request))
                {
                    return Err(RouteError::new(
                        RouteFailureKind::AccessDenied,
                        "Control requests must not carry Native target or fallback headers.",
                    ));
                }
            }
            RemoteTransportRole::NativeProduct => {
                if lower == HEADER_ROUTE_SESSION_TOKEN
                    || (lower == HEADER_ROUTE_DEVICE_PROOF
                        && (!request.headers.contains_key(HEADER_DEVICE_KEY_ID)
                            || !request
                                .headers
                                .contains_key(HEADER_NEGOTIATED_NATIVE_FALLBACK)))
                {
                    return Err(RouteError::new(
                        RouteFailureKind::AccessDenied,
                        "Native product requests must not carry restricted route session headers.",
                    ));
                }
            }
            RemoteTransportRole::AlternateChallenge { route_kind } => {
                if lower == "authorization"
                    || lower == HEADER_COMPUTER_TARGET
                    || lower == HEADER_NEGOTIATED_NATIVE_FALLBACK
                    || lower == HEADER_DEVICE_KEY_ID
                    || lower == HEADER_ROUTE_SESSION_TOKEN
                    || lower == HEADER_ROUTE_DEVICE_PROOF
                {
                    return Err(RouteError::new(
                        RouteFailureKind::AccessDenied,
                        "Host challenge probes must be credential-free.",
                    )
                    .with_route_kind(route_kind));
                }
            }
            RemoteTransportRole::AlternateSessionCreate { route_kind } => {
                if lower == "authorization"
                    || lower == HEADER_COMPUTER_TARGET
                    || lower == HEADER_NEGOTIATED_NATIVE_FALLBACK
                    || lower == HEADER_DEVICE_KEY_ID
                    || lower == HEADER_ROUTE_SESSION_TOKEN
                    || lower == HEADER_ROUTE_DEVICE_PROOF
                {
                    return Err(RouteError::new(
                        RouteFailureKind::AccessDenied,
                        "Alternate session creation must not carry Cloud bearer, Native target, or fallback headers.",
                    )
                    .with_route_kind(route_kind));
                }
            }
            RemoteTransportRole::AlternateProduct { route_kind } => {
                if lower == "authorization"
                    || lower == HEADER_COMPUTER_TARGET
                    || lower == HEADER_NEGOTIATED_NATIVE_FALLBACK
                    || lower == HEADER_DEVICE_KEY_ID
                {
                    return Err(RouteError::new(
                        RouteFailureKind::AccessDenied,
                        "Restricted Direct/Tunnel requests must use x-talos-route-session and x-talos-device-proof only.",
                    )
                    .with_route_kind(route_kind));
                }
                if let Some(cloud) = cloud_token {
                    if !cloud.is_empty() && value.contains(cloud) {
                        return Err(RouteError::new(
                            RouteFailureKind::AccessDenied,
                            "Cloud bearer credentials must never be sent to Direct or Tunnel origins.",
                        )
                        .with_route_kind(route_kind));
                    }
                }
            }
        }
    }
    if let RemoteTransportRole::AlternateProduct { route_kind } = request.role {
        let has_session = request.headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case(HEADER_ROUTE_SESSION_TOKEN) && !v.trim().is_empty()
        });
        let has_proof = request.headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case(HEADER_ROUTE_DEVICE_PROOF) && !v.trim().is_empty()
        });
        if !has_session || !has_proof {
            return Err(RouteError::new(
                RouteFailureKind::Unauthenticated,
                "Restricted Direct/Tunnel requests require x-talos-route-session and x-talos-device-proof.",
            )
            .with_route_kind(route_kind));
        }
    }
    Ok(())
}

pub(crate) fn is_route_draining_header(headers: &BTreeMap<String, String>) -> bool {
    headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case(HEADER_ROUTE_DRAINING) && v.trim() == "1")
}

pub(crate) fn parse_retry_after_ms(headers: &BTreeMap<String, String>) -> Option<u64> {
    let raw = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))?
        .1
        .trim();
    raw.parse::<u64>().ok().map(|s| s.saturating_mul(1_000))
}

pub(crate) fn status_to_failure_kind(
    status: u16,
    api_code: Option<ErrorCode>,
    fallback: RouteFailureKind,
) -> RouteFailureKind {
    if let Some(code) = api_code {
        return match code {
            ErrorCode::Unauthenticated => RouteFailureKind::Unauthenticated,
            ErrorCode::PermissionDenied => RouteFailureKind::AccessDenied,
            ErrorCode::Conflict => RouteFailureKind::ConflictingRouteMode,
            ErrorCode::InvalidRequest => fallback,
            _ => match status {
                401 => RouteFailureKind::Unauthenticated,
                403 => RouteFailureKind::AccessDenied,
                _ => fallback,
            },
        };
    }
    match StatusCode::from_u16(status) {
        Ok(s) if s.is_redirection() => RouteFailureKind::RedirectRejected,
        Ok(StatusCode::UNAUTHORIZED) => RouteFailureKind::Unauthenticated,
        Ok(StatusCode::FORBIDDEN) => RouteFailureKind::AccessDenied,
        Ok(StatusCode::CONFLICT) => RouteFailureKind::ConflictingRouteMode,
        Ok(StatusCode::METHOD_NOT_ALLOWED) | Ok(StatusCode::NOT_FOUND) => {
            RouteFailureKind::OperationNotAllowed
        }
        _ => fallback,
    }
}

fn signed_demand_target(request: &RemoteHttpRequest) -> bool {
    if !request.headers.contains_key(HEADER_DEVICE_KEY_ID) {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(&request.url) else {
        return false;
    };
    let parts: Vec<_> = url.path().split('/').collect();
    match parts.as_slice() {
        ["", "v1", "computers", id, "demand"] => !id.is_empty() && request.method == Method::POST,
        ["", "v1", "computers", id, "demand", handle] => {
            !id.is_empty() && !handle.is_empty() && request.method == Method::DELETE
        }
        _ => false,
    }
}
