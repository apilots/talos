//! Narrow Host-injected authentication contract and verified principal types
//! for restricted LAN Direct and Tunnel Gateway ingress (feat-075 stage 4).

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use talos_auth::{RequestIdentity, UserRole, UserType};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    validate_https_origin, CreateRouteSessionRequest, CreateRouteSessionResponse, RouteKind,
    RouteOperation, RouteSessionChallengeRequest, RouteSessionChallengeResponse,
};
use tokio_util::sync::CancellationToken;

/// Dedicated header carrying the scoped route session token issued by
/// `POST /v1/route-sessions`. Cloud bearer tokens and `Authorization` are never
/// accepted on restricted ingress.
pub const HEADER_ROUTE_SESSION_TOKEN: &str = "x-talos-route-session";

/// Dedicated header carrying the per-request device proof bound to the active
/// route session.
pub const HEADER_ROUTE_DEVICE_PROOF: &str = "x-talos-device-proof";

pub const DEFAULT_MAX_CHALLENGE_BODY_BYTES: usize = 4 * 1024;
pub const DEFAULT_MAX_CREATE_SESSION_BODY_BYTES: usize = 8 * 1024;
pub const DEFAULT_MAX_URI_BYTES: usize = 2048;
pub const DEFAULT_MAX_HEADER_COUNT: usize = 32;
pub const DEFAULT_MAX_HEADER_VALUE_BYTES: usize = 2048;
pub const MAX_CHALLENGE_NONCE_BYTES: usize = 256;

/// Configuration for a restricted Direct or Tunnel Gateway router mounted by
/// `talos-base`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestrictedIngressConfig {
    pub route_kind: RouteKind,
    pub computer_id: String,
    pub expected_origin: String,
    pub allowed_origins: Vec<String>,
    pub max_challenge_body_bytes: usize,
    pub max_create_session_body_bytes: usize,
    pub max_uri_bytes: usize,
    pub max_header_count: usize,
    pub max_header_value_bytes: usize,
}

impl RestrictedIngressConfig {
    /// Create a validated configuration for either `RouteKind::Direct` or
    /// `RouteKind::Tunnel` with conservative size limits.
    pub fn new(
        route_kind: RouteKind,
        computer_id: impl Into<String>,
        expected_origin: impl Into<String>,
    ) -> TalosResult<Self> {
        let config = Self {
            route_kind,
            computer_id: computer_id.into(),
            expected_origin: expected_origin.into(),
            allowed_origins: Vec::new(),
            max_challenge_body_bytes: DEFAULT_MAX_CHALLENGE_BODY_BYTES,
            max_create_session_body_bytes: DEFAULT_MAX_CREATE_SESSION_BODY_BYTES,
            max_uri_bytes: DEFAULT_MAX_URI_BYTES,
            max_header_count: DEFAULT_MAX_HEADER_COUNT,
            max_header_value_bytes: DEFAULT_MAX_HEADER_VALUE_BYTES,
        };
        config.validate()?;
        Ok(config)
    }

    /// Configure exact browser origins permitted to send `Origin` headers.
    pub fn with_allowed_origins(
        mut self,
        origins: impl IntoIterator<Item = impl Into<String>>,
    ) -> TalosResult<Self> {
        self.allowed_origins = origins.into_iter().map(Into::into).collect();
        self.validate()?;
        Ok(self)
    }

    #[must_use]
    pub fn with_body_limits(
        mut self,
        max_challenge_body_bytes: usize,
        max_create_session_body_bytes: usize,
    ) -> Self {
        self.max_challenge_body_bytes = max_challenge_body_bytes;
        self.max_create_session_body_bytes = max_create_session_body_bytes;
        self
    }

    #[must_use]
    pub fn with_header_limits(
        mut self,
        max_header_count: usize,
        max_header_value_bytes: usize,
    ) -> Self {
        self.max_header_count = max_header_count;
        self.max_header_value_bytes = max_header_value_bytes;
        self
    }

    #[must_use]
    pub fn with_max_uri_bytes(mut self, max_uri_bytes: usize) -> Self {
        self.max_uri_bytes = max_uri_bytes;
        self
    }

    pub(super) fn validate(&self) -> TalosResult<ValidatedIngressConfig> {
        if self.route_kind == RouteKind::Native {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Restricted remote ingress supports Direct or Tunnel routes only.",
            ));
        }
        if self.computer_id.trim().is_empty() || self.computer_id.len() > 128 {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Restricted remote ingress requires a non-empty computerId.",
            ));
        }
        validate_https_origin(&self.expected_origin, self.route_kind).map_err(TalosError::from)?;
        if self.max_challenge_body_bytes == 0
            || self.max_create_session_body_bytes == 0
            || self.max_uri_bytes == 0
            || self.max_header_count == 0
            || self.max_header_value_bytes == 0
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Restricted remote ingress size limits must be greater than zero.",
            ));
        }

        let expected_authority =
            self.expected_origin
                .strip_prefix("https://")
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Restricted remote ingress expectedOrigin must use https://.",
                    )
                })?;
        let expected_host = ExpectedHost::parse(expected_authority)?;

        let mut allowed_origins = BTreeSet::new();
        for origin in &self.allowed_origins {
            validate_browser_origin(origin)?;
            allowed_origins.insert(origin.clone());
        }

        Ok(ValidatedIngressConfig {
            route_kind: self.route_kind,
            computer_id: self.computer_id.clone(),
            expected_origin: self.expected_origin.clone(),
            expected_host,
            allowed_origins,
            max_challenge_body_bytes: self.max_challenge_body_bytes,
            max_create_session_body_bytes: self.max_create_session_body_bytes,
            max_uri_bytes: self.max_uri_bytes,
            max_header_count: self.max_header_count,
            max_header_value_bytes: self.max_header_value_bytes,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExpectedHost {
    host_lower: String,
    port: u16,
    explicit_port: bool,
}

impl ExpectedHost {
    fn parse(authority: &str) -> TalosResult<Self> {
        let (host, port, explicit_port) = split_host_port(authority)?;
        Ok(Self {
            host_lower: host.to_ascii_lowercase(),
            port: port.unwrap_or(443),
            explicit_port,
        })
    }

    pub(super) fn matches(&self, candidate: &str) -> bool {
        let Ok((host, port, has_port)) = split_host_port(candidate) else {
            return false;
        };
        if !host.eq_ignore_ascii_case(&self.host_lower) {
            return false;
        }
        if self.explicit_port {
            has_port && port == Some(self.port)
        } else {
            !has_port || port == Some(443)
        }
    }
}

fn split_host_port(authority: &str) -> TalosResult<(&str, Option<u16>, bool)> {
    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
        || authority.contains('@')
        || authority.chars().any(char::is_whitespace)
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Invalid Host authority.",
        ));
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = rest.split_once(']') else {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Malformed IPv6 Host authority.",
            ));
        };
        if tail.is_empty() {
            return Ok((ipv6, None, false));
        }
        let Some(port_str) = tail.strip_prefix(':') else {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Malformed IPv6 Host port.",
            ));
        };
        let port = parse_port(port_str)?;
        return Ok((ipv6, Some(port), true));
    }

    let mut parts = authority.split(':');
    let host = parts.next().unwrap_or("");
    if host.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Empty Host authority.",
        ));
    }
    if let Some(port_str) = parts.next() {
        if parts.next().is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Ambiguous Host authority.",
            ));
        }
        let port = parse_port(port_str)?;
        return Ok((host, Some(port), true));
    }
    Ok((host, None, false))
}

fn parse_port(port_str: &str) -> TalosResult<u16> {
    let port = port_str
        .parse::<u16>()
        .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, "Invalid port in Host header."))?;
    if port == 0 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Port 0 is not valid in Host header.",
        ));
    }
    Ok(port)
}

fn validate_browser_origin(origin: &str) -> TalosResult<()> {
    let authority = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Allowed browser origin must use http:// or https://.",
            )
        })?;
    if authority == "*" || authority.contains('*') {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Wildcard origins are not permitted on restricted remote ingress.",
        ));
    }
    let _ = split_host_port(authority)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub(super) struct ValidatedIngressConfig {
    pub(super) route_kind: RouteKind,
    pub(super) computer_id: String,
    pub(super) expected_origin: String,
    pub(super) expected_host: ExpectedHost,
    pub(super) allowed_origins: BTreeSet<String>,
    pub(super) max_challenge_body_bytes: usize,
    pub(super) max_create_session_body_bytes: usize,
    pub(super) max_uri_bytes: usize,
    pub(super) max_header_count: usize,
    pub(super) max_header_value_bytes: usize,
}

/// A legacy session read or a request bound to an approved Computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRequestScope {
    pub operation: RouteOperation,
    pub session_id: String,
}

/// Caller-supplied route session credentials extracted from dedicated headers.
/// Secret fields are redacted in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteRequestProof {
    pub session_token: String,
    pub device_proof: String,
}

impl fmt::Debug for RemoteRequestProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteRequestProof")
            .field("session_token", &"[REDACTED]")
            .field("device_proof", &"[REDACTED]")
            .finish()
    }
}

/// Claims validated when constructing a [`VerifiedRemotePrincipal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePrincipalClaims {
    pub access_scope: Option<[u8; 32]>,
    pub user_id: String,
    pub username: Option<String>,
    pub role: UserRole,
    pub user_type: UserType,
    pub computer_id: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub decision_id: String,
    pub device_key_id: String,
    pub target_session_id: String,
    pub allowed_operations: Vec<RouteOperation>,
    pub expires_at: i64,
}

/// Verified scoped remote principal for Direct and Tunnel product requests.
///
/// Fields are private so callers cannot forge an `auth_disabled` identity or
/// attach a Cloud bearer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRemotePrincipal {
    pub(super) access_scope: Option<[u8; 32]>,
    user_id: String,
    username: Option<String>,
    role: UserRole,
    user_type: UserType,
    computer_id: String,
    route_id: String,
    route_kind: RouteKind,
    decision_id: String,
    device_key_id: String,
    target_session_id: String,
    allowed_operations: BTreeSet<RouteOperation>,
    expires_at: i64,
}

impl VerifiedRemotePrincipal {
    /// Validate claims and construct a scoped remote principal.
    pub fn try_new(claims: RemotePrincipalClaims) -> TalosResult<Self> {
        if claims.route_kind == RouteKind::Native {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Restricted remote principal cannot bind a Native route.",
            ));
        }
        require_non_empty(&claims.user_id, "Remote principal requires userId.")?;
        require_non_empty(&claims.computer_id, "Remote principal requires computerId.")?;
        require_non_empty(&claims.route_id, "Remote principal requires routeId.")?;
        require_non_empty(&claims.decision_id, "Remote principal requires decisionId.")?;
        require_non_empty(
            &claims.device_key_id,
            "Remote principal requires deviceKeyId.",
        )?;
        require_non_empty(
            &claims.target_session_id,
            "Remote principal requires targetSessionId.",
        )?;
        if claims.expires_at <= 0 {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Remote principal requires a positive expiresAt.",
            ));
        }
        if claims.allowed_operations.is_empty() {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Remote principal requires at least one allowed operation.",
            ));
        }
        let computer = claims
            .allowed_operations
            .contains(&RouteOperation::ComputerRequest);
        if computer != claims.access_scope.is_some()
            || computer != (claims.target_session_id == talos_types::COMPUTER_REQUEST_TARGET)
            || (computer && claims.allowed_operations.len() != 1)
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Inconsistent remote operation scope.",
            ));
        }
        let mut allowed_operations = BTreeSet::new();
        for op in claims.allowed_operations {
            if !allowed_operations.insert(op) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Remote principal allowedOperations must not contain duplicates.",
                ));
            }
        }

        Ok(Self {
            user_id: claims.user_id,
            access_scope: claims.access_scope,
            username: claims.username,
            role: claims.role,
            user_type: claims.user_type,
            computer_id: claims.computer_id,
            route_id: claims.route_id,
            route_kind: claims.route_kind,
            decision_id: claims.decision_id,
            device_key_id: claims.device_key_id,
            target_session_id: claims.target_session_id,
            allowed_operations,
            expires_at: claims.expires_at,
        })
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn computer_id(&self) -> &str {
        &self.computer_id
    }

    pub fn route_id(&self) -> &str {
        &self.route_id
    }

    pub fn route_kind(&self) -> RouteKind {
        self.route_kind
    }

    pub fn decision_id(&self) -> &str {
        &self.decision_id
    }

    pub fn device_key_id(&self) -> &str {
        &self.device_key_id
    }

    pub fn target_session_id(&self) -> &str {
        &self.target_session_id
    }

    pub fn expires_at(&self) -> i64 {
        self.expires_at
    }

    pub fn allows_operation(&self, operation: RouteOperation) -> bool {
        self.allowed_operations.contains(&operation)
    }

    pub fn matches_scope(&self, scope: &RemoteRequestScope) -> bool {
        self.target_session_id == scope.session_id && self.allows_operation(scope.operation)
    }

    pub(super) fn to_request_identity(&self) -> RequestIdentity {
        RequestIdentity {
            user_id: self.user_id.clone(),
            username: self.username.clone(),
            role: self.role,
            user_type: self.user_type,
            auth_disabled: false,
            access_token: None,
        }
    }
}

/// Pre-body session admission checked before reserving scarce upload/request
/// body capacity or reading body bytes. Does not consume replay protection or
/// authorize handler execution; final proof and replay checks remain tied to
/// the exact request body in [`RemoteIngressAuthority::authorize`].
#[derive(Debug, Clone)]
pub struct PrecheckedRemoteSession {
    pub cancellation: CancellationToken,
    pub max_body_read: Option<Duration>,
}

/// Authorized principal paired with a Host-owned cancellation token that fires
/// immediately on revocation, lease expiry, freshness expiry, or drain.
#[derive(Debug, Clone)]
pub struct AuthorizedRemoteRequest {
    pub principal: VerifiedRemotePrincipal,
    pub cancellation: CancellationToken,
}

/// Narrow Host Control boundary injected by `talos-base` into the restricted
/// Gateway ingress router.
#[async_trait]
pub trait RemoteIngressAuthority: Send + Sync {
    async fn challenge(
        &self,
        request: RouteSessionChallengeRequest,
    ) -> TalosResult<RouteSessionChallengeResponse>;

    async fn create_session(
        &self,
        request: CreateRouteSessionRequest,
    ) -> TalosResult<CreateRouteSessionResponse>;

    async fn precheck_session(
        &self,
        proof: &RemoteRequestProof,
        scope: &RemoteRequestScope,
    ) -> TalosResult<PrecheckedRemoteSession>;

    async fn authorize(
        &self,
        request_path: &str,
        proof: RemoteRequestProof,
        scope: RemoteRequestScope,
    ) -> TalosResult<AuthorizedRemoteRequest>;
}

fn require_non_empty(value: &str, message: &'static str) -> TalosResult<()> {
    if value.trim().is_empty() {
        return Err(TalosError::new(ErrorCode::PermissionDenied, message));
    }
    Ok(())
}
