//! Observable snapshots and redacted results of connector transitions.

use super::super::command_fence::FencedTransition;
use std::fmt;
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
    DrainedGenerationResurrection {
        generation: u64,
    },
    ExpiredLeaseInResponse,
    MissingRequiredCommandFence,
    CommandFenceDowngrade,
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

/// Action the runner must execute after applying a verified `HostRouteStateResponse`.
/// Intentionally redacts `connector_token` in `Debug` to prevent secret leakage.
#[derive(Clone, PartialEq, Eq)]
pub enum DesiredStateTransition {
    /// Ensure no managed connector is running (Native mode or `DesiredConnectorState::None`).
    StopConnector { desired_revision: u64 },
    /// Start or ensure the managed connector is running for this exact Tunnel target.
    EnsureTunnel {
        desired_revision: u64,
        allocation_id: String,
        allocation_generation: u64,
        binding_revision: u64,
        origin: String,
        connector_token: String,
        epoch_changed: bool,
    },
    /// Drain active Tunnel-bound work for this generation, then stop and acknowledge.
    DrainTunnel {
        desired_revision: u64,
        allocation_id: String,
        allocation_generation: u64,
        binding_revision: u64,
    },
}

impl fmt::Debug for DesiredStateTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StopConnector { desired_revision } => f
                .debug_struct("StopConnector")
                .field("desired_revision", desired_revision)
                .finish(),
            Self::EnsureTunnel {
                desired_revision,
                allocation_id,
                allocation_generation,
                binding_revision,
                origin,
                connector_token: _,
                epoch_changed,
            } => f
                .debug_struct("EnsureTunnel")
                .field("desired_revision", desired_revision)
                .field("allocation_id", allocation_id)
                .field("allocation_generation", allocation_generation)
                .field("binding_revision", binding_revision)
                .field("origin", origin)
                .field("connector_token", &"[REDACTED]")
                .field("epoch_changed", epoch_changed)
                .finish(),
            Self::DrainTunnel {
                desired_revision,
                allocation_id,
                allocation_generation,
                binding_revision,
            } => f
                .debug_struct("DrainTunnel")
                .field("desired_revision", desired_revision)
                .field("allocation_id", allocation_id)
                .field("allocation_generation", allocation_generation)
                .field("binding_revision", binding_revision)
                .finish(),
        }
    }
}

/// Result of feeding a `HostRouteStateResponse` into [`super::SupervisorState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppliedResponseOutcome {
    Apply(DesiredStateTransition),
    ApplyFenced(FencedTransition),
    Rejected(RejectionReason),
}
