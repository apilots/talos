//! Observable snapshots and redacted results of connector transitions.

use super::super::command_fence::FencedTransition;
use talos_types::computer_routes::{PublicForwarderKind, RouteReadiness};

/// Active or draining Tunnel allocation tracked by the supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveAllocationSnapshot {
    pub allocation_id: String,
    pub allocation_generation: u64,
    pub binding_revision: u64,
    pub origin: Option<String>,
    pub draining: bool,
}

/// Observable supervisor state snapshot (free of secrets and private LAN addresses).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorSnapshot {
    pub expected_public_forwarder: PublicForwarderKind,
    pub has_live_lease: bool,
    pub host_incarnation: Option<String>,
    pub authority_epoch: Option<String>,
    pub deployment_revision: Option<u64>,
    pub desired_revision: Option<u64>,
    pub acknowledged_desired_revision: Option<u64>,
    pub highest_allocation_generation: u64,
    pub reported_public_readiness: Option<RouteReadiness>,
    pub active_allocation: Option<ActiveAllocationSnapshot>,
    pub wake_pending: bool,
    pub last_rejection: Option<RejectionReason>,
    pub last_error: Option<String>,
}

/// Reason a `route-state` response was rejected without mutating connector state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectionReason {
    InvalidResponseShape(String),
    ConflictingPublicForwarder {
        expected: PublicForwarderKind,
        actual: PublicForwarderKind,
    },
    StaleDeploymentRevision {
        current: u64,
        received: u64,
    },
    StaleDesiredRevision {
        current: u64,
        received: u64,
    },
    StaleAllocationGeneration {
        highest_seen: u64,
        received: u64,
    },
    ExpiredLeaseInResponse,
    MissingRequiredCommandFence,
    StaleOwnership,
    CommandIdentityMismatch,
    StaleCommandEpoch {
        current: u64,
        received: u64,
    },
    RetiredBindingRevision {
        allocation_id: String,
        binding_revision: u64,
    },
}

/// Action the runner must execute after applying a verified
/// `HostRouteStateResponse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesiredStateTransition {
    /// Ensure no managed connector is running (Native mode or `DesiredConnectorState::None`).
    StopConnector {
        desired_revision: u64,
    },
    Command(FencedTransition),
}

/// Result of feeding a `HostRouteStateResponse` into [`super::SupervisorState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppliedResponseOutcome {
    Apply(DesiredStateTransition),
    Rejected(RejectionReason),
}
