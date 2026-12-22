use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::DesktopViewGrant;

const MAX_PENDING_ROUTES: usize = 256;
const DESKTOP_TICKET_MAX_TTL: Duration = Duration::from_secs(30);
const OAUTH_CALLBACK_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopTicketRoute {
    pub computer_id: String,
    pub stream_id: String,
}

struct DesktopTicketEntry {
    computer_id: String,
    owner_user_id: String,
    stream_id: String,
    expires_at: Instant,
}

#[derive(Clone, Default)]
pub struct DesktopTicketRouter {
    entries: Arc<Mutex<HashMap<[u8; 32], DesktopTicketEntry>>>,
}

impl DesktopTicketRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn remember(
        &self,
        computer_id: impl Into<String>,
        owner_user_id: impl Into<String>,
        grant: &DesktopViewGrant,
    ) -> TalosResult<()> {
        let computer_id = computer_id.into();
        let owner_user_id = owner_user_id.into();
        if computer_id.trim().is_empty()
            || owner_user_id.trim().is_empty()
            || grant.ticket.trim().is_empty()
            || grant.stream_id.trim().is_empty()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Desktop view grant is incomplete.",
            ));
        }
        let now_epoch = chrono::Utc::now().timestamp();
        let remaining = grant.expires_at.saturating_sub(now_epoch);
        if grant.expires_at <= now_epoch || remaining <= 0 {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "The desktop ticket has expired.",
            ));
        }
        let ttl = Duration::from_secs(remaining as u64).min(DESKTOP_TICKET_MAX_TTL);
        let key = sha256(grant.ticket.as_bytes());
        let entry = DesktopTicketEntry {
            computer_id,
            owner_user_id,
            stream_id: grant.stream_id.clone(),
            expires_at: Instant::now() + ttl,
        };

        let mut entries = self
            .entries
            .lock()
            .map_err(|_| TalosError::internal("Desktop ticket state is poisoned."))?;
        let now = Instant::now();
        entries.retain(|_, existing| existing.expires_at > now);
        if !entries.contains_key(&key) && entries.len() >= MAX_PENDING_ROUTES {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Too many pending desktop tickets.",
            ));
        }
        entries.insert(key, entry);
        Ok(())
    }

    pub fn consume(
        &self,
        actor: &Actor,
        ticket: &str,
        expected_stream_id: Option<&str>,
    ) -> TalosResult<DesktopTicketRoute> {
        let denied = || {
            TalosError::new(
                ErrorCode::PermissionDenied,
                "The desktop ticket is invalid or expired.",
            )
        };
        if actor.auth_disabled || actor.user_id.trim().is_empty() || ticket.trim().is_empty() {
            return Err(denied());
        }
        let key = sha256(ticket.as_bytes());
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| TalosError::internal("Desktop ticket state is poisoned."))?;
        let now = Instant::now();
        entries.retain(|_, existing| existing.expires_at > now);

        let matches = entries.get(&key).is_some_and(|entry| {
            entry.owner_user_id == actor.user_id
                && expected_stream_id.is_none_or(|stream| stream == entry.stream_id)
        });
        if !matches {
            return Err(denied());
        }

        let entry = entries.remove(&key).ok_or_else(denied)?;
        Ok(DesktopTicketRoute {
            computer_id: entry.computer_id,
            stream_id: entry.stream_id,
        })
    }

    pub fn revoke_computer(&self, computer_id: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, entry| entry.computer_id != computer_id);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCallbackRoute {
    pub computer_id: String,
    pub owner_user_id: String,
}

struct OAuthCallbackEntry {
    computer_id: String,
    owner_user_id: String,
    expires_at: Instant,
}

#[derive(Clone, Default)]
pub struct OAuthCallbackRouter {
    entries: Arc<Mutex<HashMap<[u8; 32], OAuthCallbackEntry>>>,
}

impl OAuthCallbackRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn remember_from_url(
        &self,
        computer_id: impl Into<String>,
        owner_user_id: impl Into<String>,
        authorization_url: &str,
    ) -> TalosResult<()> {
        let computer_id = computer_id.into();
        let owner_user_id = owner_user_id.into();
        let invalid = || {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "OAuth authorization URL is invalid.",
            )
        };
        if computer_id.trim().is_empty() || owner_user_id.trim().is_empty() {
            return Err(invalid());
        }
        let parsed = url::Url::parse(authorization_url).map_err(|_| invalid())?;
        let states: Vec<String> = parsed
            .query_pairs()
            .filter(|(name, _)| name == "state")
            .map(|(_, value)| value.into_owned())
            .collect();
        let [state] = states.as_slice() else {
            return Err(invalid());
        };
        if state.is_empty() {
            return Err(invalid());
        }

        let key = sha256(state.as_bytes());
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| TalosError::internal("OAuth callback state is poisoned."))?;
        let now = Instant::now();
        entries.retain(|_, existing| existing.expires_at > now);
        if entries.contains_key(&key) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "OAuth callback state is already registered.",
            ));
        }
        if entries.len() >= MAX_PENDING_ROUTES {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Too many pending OAuth callbacks.",
            ));
        }
        entries.insert(
            key,
            OAuthCallbackEntry {
                computer_id,
                owner_user_id,
                expires_at: now + OAUTH_CALLBACK_TTL,
            },
        );
        Ok(())
    }

    pub fn consume(&self, state: &str) -> TalosResult<OAuthCallbackRoute> {
        if state.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "OAuth callback state is required.",
            ));
        }
        let key = sha256(state.as_bytes());
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| TalosError::internal("OAuth callback state is poisoned."))?;
        let now = Instant::now();
        entries.retain(|_, existing| existing.expires_at > now);
        let entry = entries.remove(&key).ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceNotFound,
                "The OAuth callback is unavailable or expired.",
            )
        })?;
        Ok(OAuthCallbackRoute {
            computer_id: entry.computer_id,
            owner_user_id: entry.owner_user_id,
        })
    }

    pub fn revoke_computer(&self, computer_id: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, entry| entry.computer_id != computer_id);
        }
    }
}

/// Single DNS label encoding `(computer_id, preview_id)` as `r-<base36>-<base36>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewSubdomainRoute {
    computer_id: uuid::Uuid,
    preview_id: uuid::Uuid,
}

impl PreviewSubdomainRoute {
    pub fn new(computer_id: &str, preview_id: &str) -> TalosResult<Self> {
        Ok(Self {
            computer_id: uuid::Uuid::parse_str(computer_id).map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Personal preview Computer identity is invalid.",
                    error,
                )
            })?,
            preview_id: uuid::Uuid::parse_str(preview_id).map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Personal preview capability is invalid.",
                    error,
                )
            })?,
        })
    }

    pub fn host_label(&self) -> String {
        format!(
            "r-{}-{}",
            base36(self.computer_id.as_u128()),
            base36(self.preview_id.as_u128())
        )
    }

    pub fn from_host_label(label: &str) -> TalosResult<Option<Self>> {
        let Some(rest) = label.strip_prefix("r-") else {
            return Ok(None);
        };
        let invalid = || {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Personal preview routing identity is invalid.",
            )
        };
        let (computer, preview) = rest.split_once('-').ok_or_else(invalid)?;
        let decode = |value: &str| {
            if value.is_empty()
                || value.len() > 25
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            {
                return Err(invalid());
            }
            u128::from_str_radix(value, 36)
                .map(uuid::Uuid::from_u128)
                .map_err(|_| invalid())
        };
        Ok(Some(Self {
            computer_id: decode(computer)?,
            preview_id: decode(preview)?,
        }))
    }

    pub fn computer_id(&self) -> String {
        self.computer_id.to_string()
    }

    pub fn preview_id(&self) -> String {
        self.preview_id.to_string()
    }
}

fn base36(mut value: u128) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut buffer = [b'0'; 25];
    let mut index = 25;
    loop {
        index -= 1;
        buffer[index] = DIGITS[(value % 36) as usize];
        value /= 36;
        if value == 0 {
            break;
        }
    }
    buffer[index..]
        .iter()
        .map(|byte| char::from(*byte))
        .collect()
}

fn sha256(input: &[u8]) -> [u8; 32] {
    Sha256::digest(input).into()
}
