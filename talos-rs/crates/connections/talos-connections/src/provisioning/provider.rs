use std::fmt;
use std::time::Duration;

/// Default per-call wall-clock timeout for provider management I/O.
pub const DEFAULT_PROVIDER_CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// Upper bound on per-call wall-clock timeout for provider management I/O.
pub const MAX_PROVIDER_CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Deterministic clock abstraction for lifecycle timers, expiry, and cleanup scans.
pub trait LifecycleClock: Send + Sync {
    fn now_secs(&self) -> i64;
}

/// Production wall-clock implementation backed by `chrono::Utc`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemLifecycleClock;

impl LifecycleClock for SystemLifecycleClock {
    fn now_secs(&self) -> i64 {
        chrono::Utc::now().timestamp()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnsureTunnelRequest {
    /// Opaque generation tag issued by the lifecycle manager.
    pub allocation_tag: [u8; 32],
    pub revision: u64,
    pub allocation_id: String,
    pub allocation_name: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProvisionedTunnel {
    pub tunnel_id: String,
    pub hostname: String,
    pub dns_record_ids: Vec<String>,
    /// Opaque scoped connector credential delivered only to the authenticated Host.
    pub connector_credential: String,
}

impl fmt::Debug for ProvisionedTunnel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProvisionedTunnel")
            .field("tunnel_id", &self.tunnel_id)
            .field("hostname", &self.hostname)
            .field("dns_record_ids", &self.dns_record_ids)
            .field("connector_credential", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectTunnelQuery {
    pub tunnel_id: Option<String>,
    pub allocation_name: String,
    /// Opaque generation tag issued by the lifecycle manager.
    pub allocation_tag: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderTunnelStatus {
    pub tunnel_id: String,
    pub allocation_name: String,
    /// Opaque generation tag issued by the lifecycle manager.
    pub allocation_tag: [u8; 32],
    pub connector_connected: bool,
    pub owned_dns_record_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteTunnelOutcome {
    Deleted,
    AlreadyAbsent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    RateLimited { retry_after_secs: u64 },
    ConnectorStillActive,
    UnownedResource { reason: String },
    Transient(String),
    Permanent(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited { retry_after_secs } => {
                write!(f, "provider rate limited (retry after {retry_after_secs}s)")
            }
            Self::ConnectorStillActive => write!(f, "provider connector is still active"),
            Self::UnownedResource { reason } => write!(f, "unowned provider resource: {reason}"),
            Self::Transient(msg) => write!(f, "transient provider error: {msg}"),
            Self::Permanent(msg) => write!(f, "permanent provider error: {msg}"),
        }
    }
}

impl std::error::Error for ProviderError {}

/// Injected provider boundary for Tunnel management operations.
/// Implementations must never be called inside a SQLite transaction or lease lock.
#[async_trait::async_trait]
pub trait TunnelProvisioner: Send + Sync {
    /// Opt in to built-in dispatch only with inventory and read-only credential recovery.
    /// Manual pilot providers are driven by the caller.
    fn managed_dispatch(&self) -> bool {
        false
    }

    /// Process-only retirement remains opt-in pending Host cost measurements.
    /// The stopped object still counts against inventory.
    fn retain_stopped(&self) -> bool {
        false
    }

    /// Fresh external usage excluding slots already reserved in the local journal.
    async fn untracked_slots(&self) -> Result<usize, ProviderError> {
        Err(ProviderError::Permanent(
            "No verified provider inventory.".into(),
        ))
    }
    /// Recover an existing connector credential. Implementations must never create on a miss.
    async fn recover_credential(
        &self,
        _query: InspectTunnelQuery,
    ) -> Result<ProvisionedTunnel, ProviderError> {
        Err(ProviderError::Permanent(
            "Credential recovery unavailable.".into(),
        ))
    }

    async fn ensure_tunnel(
        &self,
        req: EnsureTunnelRequest,
    ) -> Result<ProvisionedTunnel, ProviderError>;

    async fn inspect_tunnel(
        &self,
        query: InspectTunnelQuery,
    ) -> Result<Option<ProviderTunnelStatus>, ProviderError>;

    /// Verify Tunnel ownership and replica state independently of DNS for forced
    /// revocation. Providers with separate DNS permissions should override this.
    async fn inspect_for_revocation(
        &self,
        query: InspectTunnelQuery,
    ) -> Result<Option<ProviderTunnelStatus>, ProviderError> {
        self.inspect_tunnel(query).await
    }

    async fn retire_credentials(&self, tunnel_id: &str) -> Result<(), ProviderError>;

    /// Delete the specified owned DNS records and return any record IDs that remain undeleted.
    async fn delete_dns_records(
        &self,
        tunnel_id: &str,
        record_ids: &[String],
    ) -> Result<Vec<String>, ProviderError>;

    async fn delete_tunnel(&self, tunnel_id: &str) -> Result<DeleteTunnelOutcome, ProviderError>;

    /// Maximum wall-clock duration allowed for a single provider I/O call.
    /// The lifecycle manager clamps the effective timeout to `[1ms, MAX_PROVIDER_CALL_TIMEOUT]`.
    fn call_timeout(&self) -> Duration {
        DEFAULT_PROVIDER_CALL_TIMEOUT
    }

    /// Explicitly disconnect active connector replicas for an ownership-verified Tunnel during
    /// forced retirement (such as unlink or abandoned create).
    ///
    /// Callers follow this with a fresh `inspect_for_revocation` verification before deleting DNS or the
    /// Tunnel. The default implementation is an additive no-op for legacy test doubles; if a
    /// replica remains connected, the post-disconnect inspection fails closed with
    /// `ProviderError::ConnectorStillActive`.
    async fn disconnect_tunnel(&self, _tunnel_id: &str) -> Result<(), ProviderError> {
        Ok(())
    }

    /// Inspect owned DNS record IDs for this allocation independently of whether the Tunnel
    /// object still exists. Implementations must return `ProviderError::UnownedResource` when a
    /// matching record fails ownership or generation verification.
    ///
    /// The default implementation returns an empty list for legacy test doubles that report DNS
    /// records only through `ProviderTunnelStatus::owned_dns_record_ids`.
    async fn inspect_residual_dns_records(
        &self,
        _query: InspectTunnelQuery,
    ) -> Result<Vec<String>, ProviderError> {
        Ok(Vec::new())
    }

    /// Delete verified owned residual DNS records when the parent Tunnel object is already absent
    /// (or its `tunnel_id` was never persisted). Returns any record IDs that remain undeleted.
    ///
    /// The default implementation delegates to `delete_dns_records` when `query.tunnel_id` is
    /// present and otherwise keeps the records quarantined.
    async fn delete_residual_dns_records(
        &self,
        query: InspectTunnelQuery,
        record_ids: &[String],
    ) -> Result<Vec<String>, ProviderError> {
        if record_ids.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(tunnel_id) = query.tunnel_id.as_deref() {
            self.delete_dns_records(tunnel_id, record_ids).await
        } else {
            Err(ProviderError::Permanent(
                "Residual DNS ownership cannot be verified.".into(),
            ))
        }
    }
}
