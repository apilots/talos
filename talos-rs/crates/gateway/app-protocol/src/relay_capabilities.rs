//! Relay protocol version and response route registration types.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub const RELAY_VERSION: u16 = 1;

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
