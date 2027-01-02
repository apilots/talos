use crate::control::device_proof::Admission;
use talos_relay_server::RelayAttachment;
type Issuer = (Option<Admission>, Option<RelayAttachment>);
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use talos_app_protocol::relay::parse_sha256_hex;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
pub use talos_types::PreviewSubdomainRoute;

const DEFAULT_MAX_PENDING_ROUTES: usize = 256;
const DEFAULT_MAX_PER_OWNER: usize = 32;
const DEFAULT_MAX_PER_COMPUTER: usize = 32;
const DESKTOP_TICKET_MAX_TTL: Duration = Duration::from_secs(30);
const OAUTH_CALLBACK_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketRouterLimits {
    pub max_entries: usize,
    pub max_per_owner: usize,
    pub max_per_computer: usize,
}

impl Default for TicketRouterLimits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_PENDING_ROUTES,
            max_per_owner: DEFAULT_MAX_PER_OWNER,
            max_per_computer: DEFAULT_MAX_PER_COMPUTER,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopTicketRoute {
    pub computer_id: String,
    pub stream_id: String,
}

struct DesktopTicketEntry {
    admission: Issuer,
    computer_id: String,
    owner_user_id: String,
    stream_id: String,
    expires_at: Instant,
}

#[derive(Clone)]
pub struct DesktopTicketRouter {
    entries: Arc<Mutex<HashMap<[u8; 32], Arc<DesktopTicketEntry>>>>,
    limits: TicketRouterLimits,
}

impl Default for DesktopTicketRouter {
    fn default() -> Self {
        Self::with_limits(TicketRouterLimits::default())
    }
}

impl DesktopTicketRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(limits: TicketRouterLimits) -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            limits,
        }
    }

    pub fn limits(&self) -> TicketRouterLimits {
        self.limits
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .map(|mut entries| {
                let now = Instant::now();
                entries.retain(|_, existing| existing.expires_at > now);
                entries.len()
            })
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn remember_digest(
        &self,
        computer_id: impl Into<String>,
        owner_user_id: impl Into<String>,
        ticket_digest_hex: &str,
        stream_id: impl Into<String>,
        expires_at: i64,
    ) -> TalosResult<()> {
        self.remember_admitted(
            (None, None),
            computer_id,
            owner_user_id,
            ticket_digest_hex,
            stream_id,
            expires_at,
        )
    }

    pub(crate) fn remember_admitted(
        &self,
        admission: Issuer,
        computer_id: impl Into<String>,
        owner_user_id: impl Into<String>,
        ticket_digest_hex: &str,
        stream_id: impl Into<String>,
        expires_at: i64,
    ) -> TalosResult<()> {
        let computer_id = computer_id.into();
        let owner_user_id = owner_user_id.into();
        let stream_id = stream_id.into();
        if computer_id.trim().is_empty()
            || owner_user_id.trim().is_empty()
            || stream_id.trim().is_empty()
            || stream_id.len() > 128
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Desktop view grant is incomplete.",
            ));
        }
        let key = parse_sha256_hex(ticket_digest_hex)?;
        let now_epoch = chrono::Utc::now().timestamp();
        let remaining = expires_at.saturating_sub(now_epoch);
        if expires_at <= now_epoch || remaining <= 0 {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "The desktop ticket has expired.",
            ));
        }
        let ttl = Duration::from_secs(remaining as u64).min(DESKTOP_TICKET_MAX_TTL);
        let entry = DesktopTicketEntry {
            admission,
            computer_id: computer_id.clone(),
            owner_user_id: owner_user_id.clone(),
            stream_id,
            expires_at: Instant::now() + ttl,
        };

        let mut entries = self
            .entries
            .lock()
            .map_err(|_| TalosError::internal("Desktop ticket state is poisoned."))?;
        let now = Instant::now();
        entries.retain(|_, existing| existing.expires_at > now);
        if entries.contains_key(&key) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Desktop ticket is already registered.",
            ));
        }
        if entries.len() >= self.limits.max_entries {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Too many pending desktop tickets.",
            ));
        }
        if entries
            .values()
            .filter(|existing| existing.owner_user_id == owner_user_id)
            .count()
            >= self.limits.max_per_owner
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Owner desktop ticket quota is exhausted.",
            ));
        }
        if entries
            .values()
            .filter(|existing| existing.computer_id == computer_id)
            .count()
            >= self.limits.max_per_computer
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Computer desktop ticket quota is exhausted.",
            ));
        }
        entries.insert(key, Arc::new(entry));
        Ok(())
    }

    pub fn consume(
        &self,
        actor: &Actor,
        ticket: &str,
        expected_stream_id: Option<&str>,
    ) -> TalosResult<DesktopTicketRoute> {
        self.consume_admitted(actor, ticket, expected_stream_id, |_, _| Ok(()))
            .map(|(route, _, _)| route)
    }

    pub(crate) fn consume_admitted(
        &self,
        actor: &Actor,
        ticket: &str,
        expected_stream_id: Option<&str>,
        verify: impl FnOnce(&str, Option<&Admission>) -> TalosResult<()>,
    ) -> TalosResult<(
        DesktopTicketRoute,
        Option<Admission>,
        Option<RelayAttachment>,
    )> {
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
        let lock = || {
            self.entries
                .lock()
                .map_err(|_| TalosError::internal("Desktop ticket state is poisoned."))
        };
        let entry = lock()?
            .get(&key)
            .filter(|entry| {
                entry.expires_at > Instant::now()
                    && entry.owner_user_id == actor.user_id
                    && expected_stream_id.is_none_or(|stream| stream == entry.stream_id)
            })
            .cloned()
            .ok_or_else(denied)?;

        // Verify outside the shared lock. A failed exchange must not burn another device's ticket.
        verify(&entry.computer_id, entry.admission.0.as_ref())?;
        let mut entries = lock()?;
        if entry.expires_at <= Instant::now()
            || !entries
                .get(&key)
                .is_some_and(|current| Arc::ptr_eq(current, &entry))
        {
            return Err(denied());
        }
        entries.remove(&key);
        drop(entries);
        if entry
            .admission
            .0
            .as_ref()
            .is_some_and(|guard| !guard.valid())
            || entry
                .admission
                .1
                .as_ref()
                .is_some_and(|attachment| !attachment.active())
        {
            return Err(denied());
        }
        Ok((
            DesktopTicketRoute {
                computer_id: entry.computer_id.clone(),
                stream_id: entry.stream_id.clone(),
            },
            entry.admission.0.clone(),
            entry.admission.1.clone(),
        ))
    }

    pub fn revoke_computer(&self, computer_id: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, entry| entry.computer_id != computer_id);
        }
    }

    pub fn revoke_owner(&self, owner_user_id: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, entry| entry.owner_user_id != owner_user_id);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCallbackRoute {
    pub computer_id: String,
    pub owner_user_id: String,
}

struct OAuthCallbackEntry {
    admission: Issuer,
    computer_id: String,
    owner_user_id: String,
    expires_at: Instant,
}

#[derive(Clone)]
pub struct OAuthCallbackRouter {
    entries: Arc<Mutex<HashMap<[u8; 32], OAuthCallbackEntry>>>,
    limits: TicketRouterLimits,
}

impl Default for OAuthCallbackRouter {
    fn default() -> Self {
        Self::with_limits(TicketRouterLimits::default())
    }
}

impl OAuthCallbackRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(limits: TicketRouterLimits) -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            limits,
        }
    }

    pub fn limits(&self) -> TicketRouterLimits {
        self.limits
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .map(|mut entries| {
                let now = Instant::now();
                entries.retain(|_, existing| existing.expires_at > now);
                entries.len()
            })
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn remember_digest(
        &self,
        computer_id: impl Into<String>,
        owner_user_id: impl Into<String>,
        state_digest_hex: &str,
        expires_at: i64,
    ) -> TalosResult<()> {
        self.remember_admitted(
            (None, None),
            computer_id,
            owner_user_id,
            state_digest_hex,
            expires_at,
        )
    }

    pub(crate) fn remember_admitted(
        &self,
        admission: Issuer,
        computer_id: impl Into<String>,
        owner_user_id: impl Into<String>,
        state_digest_hex: &str,
        expires_at: i64,
    ) -> TalosResult<()> {
        let computer_id = computer_id.into();
        let owner_user_id = owner_user_id.into();
        if computer_id.trim().is_empty() || owner_user_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "OAuth callback registration is incomplete.",
            ));
        }
        let key = parse_sha256_hex(state_digest_hex)?;
        let now_epoch = chrono::Utc::now().timestamp();
        let remaining = expires_at.saturating_sub(now_epoch);
        if expires_at <= now_epoch || remaining <= 0 {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "The OAuth callback state has expired.",
            ));
        }
        let ttl = Duration::from_secs(remaining as u64).min(OAUTH_CALLBACK_TTL);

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
        if entries.len() >= self.limits.max_entries {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Too many pending OAuth callbacks.",
            ));
        }
        if entries
            .values()
            .filter(|existing| existing.owner_user_id == owner_user_id)
            .count()
            >= self.limits.max_per_owner
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Owner OAuth callback quota is exhausted.",
            ));
        }
        if entries
            .values()
            .filter(|existing| existing.computer_id == computer_id)
            .count()
            >= self.limits.max_per_computer
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Computer OAuth callback quota is exhausted.",
            ));
        }
        entries.insert(
            key,
            OAuthCallbackEntry {
                admission,
                computer_id,
                owner_user_id,
                expires_at: now + ttl,
            },
        );
        Ok(())
    }

    pub fn consume(&self, state: &str) -> TalosResult<OAuthCallbackRoute> {
        self.consume_admitted(state).map(|(route, _, _)| route)
    }

    pub(crate) fn consume_admitted(
        &self,
        state: &str,
    ) -> TalosResult<(
        OAuthCallbackRoute,
        Option<Admission>,
        Option<RelayAttachment>,
    )> {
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
        if entry
            .admission
            .0
            .as_ref()
            .is_some_and(|guard| !guard.valid())
            || entry
                .admission
                .1
                .as_ref()
                .is_some_and(|attachment| !attachment.active())
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Callback authorization expired.",
            ));
        }
        Ok((
            OAuthCallbackRoute {
                computer_id: entry.computer_id,
                owner_user_id: entry.owner_user_id,
            },
            entry.admission.0,
            entry.admission.1,
        ))
    }

    pub fn revoke_computer(&self, computer_id: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, entry| entry.computer_id != computer_id);
        }
    }

    pub fn revoke_owner(&self, owner_user_id: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, entry| entry.owner_user_id != owner_user_id);
        }
    }
}

fn sha256(input: &[u8]) -> [u8; 32] {
    Sha256::digest(input).into()
}
