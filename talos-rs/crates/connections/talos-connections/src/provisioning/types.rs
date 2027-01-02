use std::fmt;

use crate::store::CleanupReason;

#[derive(Debug, Clone)]
pub struct TunnelLifecycleConfig {
    /// Approved deployment-wide Tunnel slot capacity.
    pub deployment_max_slots: usize,
    /// Reserved headroom kept unused below `deployment_max_slots`.
    pub deployment_headroom_slots: usize,
    /// Maximum occupied Tunnel slots per owner account.
    pub per_owner_max_slots: usize,
    /// Maximum activation reservation TTL in seconds (default 60s).
    pub max_demand_reservation_secs: i64,
    /// Bounded retry delay returned while provisioning or draining.
    pub retry_after_secs: u64,
    /// Master cleanup worker switch (rechecked at dequeue).
    pub cleanup_enabled: bool,
    /// Dry-run mode: scan reports candidates only and dequeue performs zero deletions.
    pub cleanup_dry_run: bool,
    /// Disconnected connector threshold in seconds (default 120 min).
    pub disconnected_timeout_secs: i64,
    /// Never-connected allocation threshold in seconds (default 60 min).
    pub never_connected_timeout_secs: i64,
    /// Optional healthy online idle retirement threshold in seconds (`None` keeps warm).
    pub online_idle_retirement_secs: Option<i64>,
    /// Maximum time to wait for a Host drain acknowledgment before lease-fenced recovery.
    pub host_drain_timeout_secs: i64,
    /// Bounded page size per cleanup scan.
    pub scan_page_limit: usize,
    /// Bounded number of cleanup jobs enqueued per scan.
    pub scan_job_budget: usize,
    /// Base retry backoff in seconds.
    pub base_backoff_secs: u64,
    /// Maximum retry backoff in seconds.
    pub max_backoff_secs: u64,
    /// Attempts before a failing cleanup job transitions to `stuck`.
    pub max_cleanup_attempts: u32,
    /// Upper bound on total live in-memory demand handles across all Computers.
    pub max_in_memory_demands: usize,
    /// Upper bound on live in-memory demand handles for a single Computer.
    pub max_demands_per_node: usize,
    /// Upper bound on cached ephemeral connector credentials in memory.
    pub max_cached_credentials: usize,
}

impl Default for TunnelLifecycleConfig {
    fn default() -> Self {
        Self {
            deployment_max_slots: 1_000,
            deployment_headroom_slots: 100,
            per_owner_max_slots: 10,
            max_demand_reservation_secs: 60,
            retry_after_secs: 2,
            cleanup_enabled: true,
            cleanup_dry_run: true,
            disconnected_timeout_secs: 120 * 60,
            never_connected_timeout_secs: 60 * 60,
            online_idle_retirement_secs: None,
            host_drain_timeout_secs: crate::LEASE_SECONDS,
            scan_page_limit: 100,
            scan_job_budget: 20,
            base_backoff_secs: 5,
            max_backoff_secs: 300,
            max_cleanup_attempts: 8,
            max_in_memory_demands: 4_096,
            max_demands_per_node: 256,
            max_cached_credentials: 1_024,
        }
    }
}

impl TunnelLifecycleConfig {
    pub fn effective_deployment_max_slots(&self) -> usize {
        self.deployment_max_slots
            .saturating_sub(self.deployment_headroom_slots)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelReadiness {
    Wakeable,
    Starting {
        revision: u64,
        allocation_id: String,
        retry_after_secs: u64,
    },
    Ready {
        revision: u64,
        allocation_id: String,
        hostname: String,
        connector_incarnation: String,
    },
    Draining {
        revision: u64,
        retry_after_secs: u64,
    },
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemandRequest {
    pub issuer: String,
    pub owner_user_id: String,
    pub device_id: String,
    pub node_id: String,
    pub client_request_id: String,
    pub host_lease_live: bool,
    pub ttl_secs: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemandHandle {
    pub handle_id: String,
    pub node_id: String,
    pub revision: u64,
    pub allocation_id: String,
    pub expires_at: i64,
    pub readiness: TunnelReadiness,
    pub retry_after_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseDemandRequest {
    pub issuer: String,
    pub owner_user_id: String,
    pub device_id: String,
    pub node_id: String,
    pub handle_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseDemandOutcome {
    Released,
    AlreadyReleased,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileOutcome {
    Provisioned {
        node_id: String,
        revision: u64,
        tunnel_id: String,
        hostname: String,
    },
    NothingPending {
        node_id: String,
    },
    StaleFenced {
        node_id: String,
        revision: u64,
        tunnel_id: String,
    },
    RateLimited {
        node_id: String,
        retry_after_secs: u64,
    },
    Failed {
        node_id: String,
        error: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub enum DesiredHostTunnelState {
    Run {
        revision: u64,
        allocation_id: String,
        tunnel_id: String,
        hostname: String,
        connector_credential: String,
    },
    Drain {
        revision: u64,
        allocation_id: String,
    },
}

impl fmt::Debug for DesiredHostTunnelState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Run {
                revision,
                allocation_id,
                tunnel_id,
                hostname,
                connector_credential: _,
            } => f
                .debug_struct("Run")
                .field("revision", revision)
                .field("allocation_id", allocation_id)
                .field("tunnel_id", tunnel_id)
                .field("hostname", hostname)
                .field("connector_credential", &"<redacted>")
                .finish(),
            Self::Drain {
                revision,
                allocation_id,
            } => f
                .debug_struct("Drain")
                .field("revision", revision)
                .field("allocation_id", allocation_id)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReadinessReport {
    pub owner_user_id: String,
    pub node_id: String,
    pub revision: u64,
    pub allocation_id: String,
    pub connector_incarnation: String,
    pub recovery_capable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishReadinessOutcome {
    Published,
    StaleRejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostActivityReport {
    pub owner_user_id: String,
    pub node_id: String,
    pub revision: u64,
    pub activity_generation: u64,
    /// Pending Tunnel-bound admissions only (never Direct work).
    pub pending_tunnel_work: u64,
    /// Live Tunnel-bound operations only (idle SSE, previews, Range bodies, media sockets).
    pub active_tunnel_work: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityReportOutcome {
    Updated,
    StaleRejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedShutdownRequest {
    pub owner_user_id: String,
    pub node_id: String,
    pub revision: u64,
    /// Optional reconnect window during an update handoff; retains allocation when set.
    pub update_handoff_secs: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedShutdownOutcome {
    Enqueued,
    AlreadyEnqueued,
    RetainedForUpdateHandoff,
    Busy,
    StaleRejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDrainAck {
    pub owner_user_id: String,
    pub node_id: String,
    pub revision: u64,
    pub allocation_id: String,
    pub activity_generation: u64,
    /// Rechecked live Tunnel-bound work under the Host admission lock.
    pub remaining_work: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrainAckOutcome {
    AcceptedForDeletion,
    AbortedLiveWork,
    StaleRejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlinkOutcome {
    FencedAndEnqueued { revision: u64 },
    NoActiveBinding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupCandidate {
    pub node_id: String,
    pub owner_user_id: String,
    pub revision: u64,
    pub allocation_id: String,
    pub reason: CleanupReason,
    pub cutoff_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupScanReport {
    pub scanned_bindings: usize,
    pub candidates: Vec<CleanupCandidate>,
    pub enqueued_jobs: usize,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupRunReport {
    pub skipped_disabled_or_dry_run: bool,
    pub rate_limit_paused: bool,
    pub processed: usize,
    pub completed: usize,
    pub awaiting_host_drain: usize,
    pub cancelled: usize,
    pub retried: usize,
    pub stuck: usize,
    pub reopened_nodes: Vec<String>,
    pub max_orphan_age_secs: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupRecoveryReport {
    pub provisioning_reconciled: usize,
    pub active_cleanup_jobs: usize,
    pub stuck_cleanup_jobs: usize,
    pub max_orphan_age_secs: i64,
}
