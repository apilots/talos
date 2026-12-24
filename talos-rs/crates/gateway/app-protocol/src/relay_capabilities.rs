//! Relay protocol version negotiation, capabilities, and response route registration types.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt};
use talos_error::{ErrorCode, TalosError, TalosResult};

pub const RELAY_MIN_VERSION: u16 = 1;
pub const RELAY_VERSION: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RelayCapability {
    ResponseRouteRegistration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayHandshakePolicy {
    pub min_version: u16,
    pub max_version: u16,
    pub supported_capabilities: BTreeSet<RelayCapability>,
    pub required_capabilities: BTreeSet<RelayCapability>,
}

impl Default for RelayHandshakePolicy {
    fn default() -> Self {
        let mut supported_capabilities = BTreeSet::new();
        supported_capabilities.insert(RelayCapability::ResponseRouteRegistration);
        Self {
            min_version: RELAY_MIN_VERSION,
            max_version: RELAY_VERSION,
            supported_capabilities,
            required_capabilities: BTreeSet::new(),
        }
    }
}

impl RelayHandshakePolicy {
    pub fn v1() -> Self {
        Self {
            min_version: 1,
            max_version: 1,
            supported_capabilities: BTreeSet::new(),
            required_capabilities: BTreeSet::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayNegotiated {
    pub version: u16,
    pub agreed_capabilities: BTreeSet<RelayCapability>,
}

impl Default for RelayNegotiated {
    fn default() -> Self {
        let mut agreed_capabilities = BTreeSet::new();
        agreed_capabilities.insert(RelayCapability::ResponseRouteRegistration);
        Self {
            version: RELAY_VERSION,
            agreed_capabilities,
        }
    }
}

pub fn negotiate_relay_handshake(
    server_policy: &RelayHandshakePolicy,
    host_version: u16,
    host_min_version: Option<u16>,
    host_supported: &BTreeSet<RelayCapability>,
    host_required: &BTreeSet<RelayCapability>,
) -> TalosResult<RelayNegotiated> {
    let host_min = host_min_version.unwrap_or(host_version);
    let host_max = host_version;
    if host_min < 1
        || host_min > host_max
        || server_policy.min_version < 1
        || server_policy.min_version > server_policy.max_version
    {
        return Err(invalid("Invalid relay protocol version range."));
    }
    if !host_required.is_subset(host_supported) {
        return Err(invalid(
            "Relay host required capabilities must also be advertised as supported.",
        ));
    }
    if !server_policy
        .required_capabilities
        .is_subset(&server_policy.supported_capabilities)
    {
        return Err(invalid(
            "Relay server required capabilities must also be advertised as supported.",
        ));
    }
    let low = host_min.max(server_policy.min_version);
    let high = host_max.min(server_policy.max_version);
    if low > high {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!(
                "Unsupported relay protocol version: host supports {host_min}..={host_max}, relay supports {}..={}.",
                server_policy.min_version, server_policy.max_version
            ),
        ));
    }
    let mut agreed_capabilities: BTreeSet<RelayCapability> = server_policy
        .supported_capabilities
        .intersection(host_supported)
        .copied()
        .collect();
    if high < 2 {
        agreed_capabilities.remove(&RelayCapability::ResponseRouteRegistration);
    }
    let missing_for_host: Vec<_> = host_required
        .difference(&agreed_capabilities)
        .copied()
        .collect();
    if !missing_for_host.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("Relay server is missing required host capabilities: {missing_for_host:?}."),
        ));
    }
    let missing_for_server: Vec<_> = server_policy
        .required_capabilities
        .difference(&agreed_capabilities)
        .copied()
        .collect();
    if !missing_for_server.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("Relay host is missing required capabilities: {missing_for_server:?}."),
        ));
    }
    Ok(RelayNegotiated {
        version: high,
        agreed_capabilities,
    })
}

pub fn validate_host_ready(
    host_policy: &RelayHandshakePolicy,
    version: u16,
    agreed_capabilities: &BTreeSet<RelayCapability>,
) -> TalosResult<RelayNegotiated> {
    if version < host_policy.min_version || version > host_policy.max_version {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!(
                "Unsupported relay protocol version {version}: host supports {}..={}.",
                host_policy.min_version, host_policy.max_version
            ),
        ));
    }
    if !agreed_capabilities.is_subset(&host_policy.supported_capabilities) {
        return Err(invalid(
            "Relay server agreed to unsupported host capabilities.",
        ));
    }
    if version < 2 && agreed_capabilities.contains(&RelayCapability::ResponseRouteRegistration) {
        return Err(invalid(
            "Relay capability responseRouteRegistration requires protocol version 2 or newer.",
        ));
    }
    let missing: Vec<_> = host_policy
        .required_capabilities
        .difference(agreed_capabilities)
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("Relay server did not agree to required host capabilities: {missing:?}."),
        ));
    }
    Ok(RelayNegotiated {
        version,
        agreed_capabilities: agreed_capabilities.clone(),
    })
}

/// Transient route registration derived by the Host from typed product results.
/// Carries only SHA-256 digests and non-secret routing metadata, never raw tickets or states.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum RelayRouteRegistration {
    #[serde(rename_all = "camelCase")]
    McpOAuthCallback {
        state_digest: String,
        expires_at: i64,
    },
    #[serde(rename_all = "camelCase")]
    DesktopMedia {
        ticket_digest: String,
        media_stream_id: String,
        expires_at: i64,
    },
}

impl fmt::Debug for RelayRouteRegistration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::McpOAuthCallback { expires_at, .. } => f
                .debug_struct("McpOAuthCallback")
                .field("state_digest", &"<redacted>")
                .field("expires_at", expires_at)
                .finish(),
            Self::DesktopMedia {
                media_stream_id,
                expires_at,
                ..
            } => f
                .debug_struct("DesktopMedia")
                .field("ticket_digest", &"<redacted>")
                .field("media_stream_id", media_stream_id)
                .field("expires_at", expires_at)
                .finish(),
        }
    }
}

pub fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

pub fn parse_sha256_hex(digest: &str) -> TalosResult<[u8; 32]> {
    let invalid_digest = || invalid("Relay route digest is invalid.");
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid_digest());
    }
    let mut out = [0u8; 32];
    let bytes = digest.as_bytes();
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = (bytes[idx * 2] as char)
            .to_digit(16)
            .ok_or_else(invalid_digest)? as u8;
        let lo = (bytes[idx * 2 + 1] as char)
            .to_digit(16)
            .ok_or_else(invalid_digest)? as u8;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

pub fn build_preview_resource_base_url(
    preview_origin: &str,
    computer_id: &str,
    preview_id: &str,
) -> TalosResult<String> {
    let mut origin = url::Url::parse(preview_origin)
        .map_err(|e| TalosError::internal_with_source("Resolve preview base URL.", e))?;
    let host = origin
        .host_str()
        .ok_or_else(|| TalosError::internal("Preview base URL has no host."))?
        .to_owned();
    let route = talos_types::PreviewSubdomainRoute::new(computer_id, preview_id)?;
    origin
        .set_host(Some(&format!("{}.{host}", route.host_label())))
        .map_err(|e| TalosError::internal_with_source("Resolve isolated preview host.", e))?;
    origin.set_path("/");
    origin.set_query(None);
    origin.set_fragment(None);
    Ok(origin.to_string())
}

impl RelayRouteRegistration {
    pub fn from_mcp_oauth(
        response: &talos_types::McpAuthenticationStartResponse,
    ) -> TalosResult<Self> {
        let invalid_url = || invalid("OAuth authorization URL is invalid.");
        let parsed = url::Url::parse(&response.authorization_url).map_err(|_| invalid_url())?;
        let states: Vec<String> = parsed
            .query_pairs()
            .filter(|(name, _)| name == "state")
            .map(|(_, value)| value.into_owned())
            .collect();
        let [state] = states.as_slice() else {
            return Err(invalid_url());
        };
        if state.is_empty() || response.expires_at <= 0 {
            return Err(invalid_url());
        }
        Ok(Self::McpOAuthCallback {
            state_digest: sha256_hex(state.as_bytes()),
            expires_at: response.expires_at,
        })
    }

    pub fn from_desktop_grant(grant: &talos_types::DesktopViewGrant) -> TalosResult<Self> {
        if grant.ticket.trim().is_empty()
            || grant.stream_id.trim().is_empty()
            || grant.stream_id.len() > 128
            || grant.expires_at <= 0
        {
            return Err(invalid("Desktop view grant is incomplete."));
        }
        Ok(Self::DesktopMedia {
            ticket_digest: sha256_hex(grant.ticket.as_bytes()),
            media_stream_id: grant.stream_id.clone(),
            expires_at: grant.expires_at,
        })
    }

    pub fn validate(&self) -> TalosResult<()> {
        match self {
            Self::McpOAuthCallback {
                state_digest,
                expires_at,
            } => {
                parse_sha256_hex(state_digest)?;
                if *expires_at <= 0 {
                    return Err(invalid("OAuth callback registration expiry is invalid."));
                }
                Ok(())
            }
            Self::DesktopMedia {
                ticket_digest,
                media_stream_id,
                expires_at,
            } => {
                parse_sha256_hex(ticket_digest)?;
                if media_stream_id.trim().is_empty()
                    || media_stream_id.len() > 128
                    || *expires_at <= 0
                {
                    return Err(invalid("Desktop media registration metadata is invalid."));
                }
                Ok(())
            }
        }
    }
}

fn invalid(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}
