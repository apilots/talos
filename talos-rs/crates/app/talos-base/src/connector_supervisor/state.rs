//! Pure state machine and generation-fencing logic for [`super::ConnectorSupervisor`].

use std::time::Duration;

use talos_types::computer_routes::{
    ConnectorCommand, ConnectorCommandAck, ConnectorCommandAckOutcome, DesiredConnectorState,
    HostRouteStateResponse, PublicForwarderKind, RouteBindingActivity, RouteKind, RouteReadiness,
};
use uuid::Uuid;

use crate::connections_session::ConnectionLeaseUpdate;

use super::command_fence::HostCommandFenceState;
use super::{ConnectorHealth, ManagedConnectorStatus};

mod outcome;
pub use outcome::{
    ActiveAllocationSnapshot, AppliedResponseOutcome, DesiredStateTransition, RejectionReason,
    SupervisorSnapshot,
};

#[derive(Clone, PartialEq, Eq)]
struct LeaseIdentity {
    node_id: String,
    token: String,
    owner_user_id: String,
}

impl LeaseIdentity {
    fn from_update(update: &ConnectionLeaseUpdate) -> Self {
        Self {
            node_id: update.auth.node_id.clone(),
            token: update.auth.token.clone(),
            owner_user_id: update.owner_user_id.clone(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct SupervisorState {
    expected_public_forwarder: PublicForwarderKind,
    lease_identity: Option<LeaseIdentity>,
    lease_expires_at: Option<i64>,
    last_watch_lease_expires_at: Option<i64>,
    invalidated_lease: Option<(LeaseIdentity, i64)>,
    host_incarnation: Option<String>,
    authority_accepted: bool,
    authority_epoch: Option<String>,
    deployment_revision: Option<u64>,
    desired_revision: Option<u64>,
    acknowledged_desired_revision: Option<u64>,
    highest_allocation_generation: u64,
    drained_generations_through: u64,
    reported_public_readiness: Option<RouteReadiness>,
    active_allocation: Option<ActiveAllocationSnapshot>,
    tunnel_local_target: Option<String>,
    pending_hint_revision: Option<u64>,
    wake_pending: bool,
    pub(super) wake_generation: u64,
    reconcile_requested: bool,
    last_rejection: Option<RejectionReason>,
    last_error: Option<String>,
    pub(super) command_fence: HostCommandFenceState,
}

impl SupervisorState {
    pub(crate) fn new(expected_public_forwarder: PublicForwarderKind) -> Self {
        Self {
            expected_public_forwarder,
            lease_identity: None,
            lease_expires_at: None,
            last_watch_lease_expires_at: None,
            invalidated_lease: None,
            host_incarnation: None,
            authority_accepted: false,
            authority_epoch: None,
            deployment_revision: None,
            desired_revision: None,
            acknowledged_desired_revision: None,
            highest_allocation_generation: 0,
            drained_generations_through: 0,
            reported_public_readiness: None,
            active_allocation: None,
            tunnel_local_target: None,
            pending_hint_revision: None,
            wake_pending: false,
            wake_generation: 0,
            reconcile_requested: false,
            last_rejection: None,
            last_error: None,
            command_fence: HostCommandFenceState::default(),
        }
    }

    pub(crate) fn snapshot(&self) -> SupervisorSnapshot {
        SupervisorSnapshot {
            expected_public_forwarder: self.expected_public_forwarder,
            has_live_lease: self.lease_identity.is_some(),
            host_incarnation: self.host_incarnation.clone(),
            authority_epoch: self.authority_epoch.clone(),
            deployment_revision: self.deployment_revision,
            desired_revision: self.desired_revision,
            acknowledged_desired_revision: self.acknowledged_desired_revision,
            highest_allocation_generation: self.highest_allocation_generation,
            reported_public_readiness: self.reported_public_readiness,
            active_allocation: self.active_allocation.clone(),
            wake_pending: self.wake_pending,
            last_rejection: self.last_rejection.clone(),
            last_error: self.last_error.clone(),
        }
    }

    pub(crate) fn host_incarnation(&self) -> Option<&str> {
        self.host_incarnation.as_deref()
    }

    pub(crate) fn is_authority_accepted(&self) -> bool {
        self.authority_accepted
    }

    pub(crate) fn mark_authority_accepted(&mut self) {
        self.authority_accepted = true;
    }

    pub(crate) fn authority_epoch(&self) -> Option<&str> {
        self.authority_epoch.as_deref()
    }

    pub(crate) fn deployment_revision(&self) -> Option<u64> {
        self.deployment_revision
    }

    pub(crate) fn acknowledged_desired_revision(&self) -> Option<u64> {
        self.acknowledged_desired_revision
    }

    pub(crate) fn reported_public_readiness(&self) -> Option<RouteReadiness> {
        self.reported_public_readiness
    }

    pub(crate) fn pending_command_ack(&self) -> Option<ConnectorCommandAck> {
        self.command_fence.pending_ack.clone()
    }

    pub(crate) fn active_tunnel_binding(&self) -> Option<(String, u64)> {
        self.active_allocation
            .as_ref()
            .map(|a| (a.allocation_id.clone(), a.binding_revision))
    }

    pub(crate) fn tunnel_local_target(&self) -> Option<&str> {
        self.tunnel_local_target.as_deref()
    }

    pub(crate) fn set_tunnel_local_target(&mut self, local_target: Option<String>) {
        self.tunnel_local_target = local_target;
    }

    pub(crate) fn record_heartbeat_hint(&mut self, hinted_revision: u64) -> bool {
        if self
            .desired_revision
            .is_some_and(|current| hinted_revision <= current)
        {
            return false;
        }
        if hinted_revision <= self.pending_hint_revision.unwrap_or(0) {
            return false;
        }
        self.pending_hint_revision = Some(hinted_revision);
        true
    }

    pub(crate) fn mark_wake_pending(&mut self) {
        self.wake_generation = self.wake_generation.wrapping_add(1);
        self.wake_pending = true;
        self.reconcile_requested = true;
    }

    pub(crate) fn mark_reconcile_requested(&mut self) {
        self.reconcile_requested = true;
    }

    pub(crate) fn take_immediate_pull_reason(&mut self) -> bool {
        let has_hint = self
            .pending_hint_revision
            .take()
            .is_some_and(|hint| self.desired_revision.is_none_or(|current| hint > current));
        // Wake remains pending until a verified response. Only its initial
        // request may bypass backoff when Control is unavailable.
        std::mem::take(&mut self.reconcile_requested) || has_hint
    }

    pub(crate) fn clear_wake_pending(&mut self) {
        self.wake_pending = false;
    }

    pub(crate) fn record_error(&mut self, message: impl Into<String>) {
        self.last_error = Some(message.into());
    }

    pub(crate) fn clear_error(&mut self) {
        self.last_error = None;
    }

    /// Update lease state. Returns `true` if the lease was lost, expired or
    /// replaced by a new incarnation (requiring fail-closed teardown of old
    /// connector/listener state).
    pub(crate) fn sync_lease(
        &mut self,
        lease: Option<&ConnectionLeaseUpdate>,
        now_unix_secs: i64,
        clock_uncertainty: Duration,
        registry_requires_fresh_incarnation: bool,
    ) -> LeaseSyncResult {
        let Some(update) = lease else {
            self.invalidated_lease = None;
            let had_lease = self.clear_lease();
            return if had_lease {
                LeaseSyncResult::LostOrExpired
            } else {
                LeaseSyncResult::NoLease
            };
        };

        if !lease_is_valid(update.lease_expires_at, now_unix_secs, clock_uncertainty) {
            let had_lease = self.clear_lease();
            return if had_lease {
                LeaseSyncResult::LostOrExpired
            } else {
                LeaseSyncResult::NoLease
            };
        }

        let incoming = LeaseIdentity::from_update(update);
        if self
            .invalidated_lease
            .as_ref()
            .is_some_and(|(id, exp)| id == &incoming && update.lease_expires_at <= *exp)
        {
            return LeaseSyncResult::NoLease;
        }

        if self.lease_identity.as_ref() == Some(&incoming) && !registry_requires_fresh_incarnation {
            // Never advance the same incarnation across an already-expired effective deadline.
            let current_effective = self.lease_expires_at.unwrap_or(update.lease_expires_at);
            let prev_watch = self
                .last_watch_lease_expires_at
                .unwrap_or(current_effective);
            if !lease_is_valid(current_effective, now_unix_secs, clock_uncertainty) {
                if update.lease_expires_at <= prev_watch {
                    self.invalidated_lease = Some((incoming, update.lease_expires_at));
                    self.clear_lease();
                    return LeaseSyncResult::LostOrExpired;
                }
                // A delayed same-auth renewal arrived after the old deadline expired:
                // fall through to establish a fresh Host incarnation instead of
                // retaining the expired incarnation or dropping the new renewal.
            } else {
                // Advance on newer watch renewal, clamp when watch expiry shortens,
                // and preserve any server-shortened deadline when watch is unchanged.
                match self.last_watch_lease_expires_at {
                    Some(prev) if update.lease_expires_at > prev => {
                        self.last_watch_lease_expires_at = Some(update.lease_expires_at);
                        self.lease_expires_at = Some(update.lease_expires_at);
                    }
                    Some(prev) if update.lease_expires_at < prev => {
                        self.last_watch_lease_expires_at = Some(update.lease_expires_at);
                        self.lease_expires_at =
                            Some(current_effective.min(update.lease_expires_at));
                    }
                    None => {
                        self.last_watch_lease_expires_at = Some(update.lease_expires_at);
                        self.lease_expires_at =
                            Some(current_effective.min(update.lease_expires_at));
                    }
                    Some(_) => {}
                }
                let effective = self.lease_expires_at.unwrap_or(update.lease_expires_at);
                if !lease_is_valid(effective, now_unix_secs, clock_uncertainty) {
                    self.invalidated_lease = Some((incoming, update.lease_expires_at));
                    self.clear_lease();
                    return LeaseSyncResult::LostOrExpired;
                }
                return LeaseSyncResult::Renewed;
            }
        }

        // Brand-new or replaced lease incarnation: assign a fresh random UUID
        // (never a process-local counter reused across restarts) and fence old watermarks.
        self.invalidated_lease = None;
        let had_previous = self.clear_lease();
        self.lease_identity = Some(incoming);
        self.lease_expires_at = Some(update.lease_expires_at);
        self.last_watch_lease_expires_at = Some(update.lease_expires_at);
        self.host_incarnation = Some(format!("inc-{}-{}", update.auth.node_id, Uuid::new_v4()));
        self.reconcile_requested = true;
        if had_previous {
            LeaseSyncResult::Replaced
        } else {
            LeaseSyncResult::Acquired
        }
    }

    /// Invalidate the active lease (e.g. after server-shortened expiry or auth
    /// rejection) and record it so the cached stale watch value cannot be replayed.
    pub(crate) fn invalidate_current_lease(&mut self) -> bool {
        if let (Some(id), Some(watch_exp)) = (
            self.lease_identity.clone(),
            self.last_watch_lease_expires_at,
        ) {
            self.invalidated_lease = Some((id, watch_exp));
        }
        self.clear_lease()
    }

    /// Fail closed: clear lease, authority epoch, readiness and allocation tracking.
    pub(crate) fn clear_lease(&mut self) -> bool {
        let had_lease = self.lease_identity.is_some()
            || self.authority_epoch.is_some()
            || self.active_allocation.is_some()
            || self.reported_public_readiness.is_some();
        self.lease_identity = None;
        self.lease_expires_at = None;
        self.last_watch_lease_expires_at = None;
        self.host_incarnation = None;
        self.authority_accepted = false;
        self.authority_epoch = None;
        self.deployment_revision = None;
        self.desired_revision = None;
        self.acknowledged_desired_revision = None;
        self.highest_allocation_generation = 0;
        self.drained_generations_through = 0;
        self.reported_public_readiness = None;
        self.active_allocation = None;
        self.tunnel_local_target = None;
        self.pending_hint_revision = None;
        self.command_fence.clear_all();
        had_lease
    }

    pub(crate) fn expected_public_forwarder(&self) -> PublicForwarderKind {
        self.expected_public_forwarder
    }

    pub(crate) fn highest_allocation_generation(&self) -> u64 {
        self.highest_allocation_generation
    }

    pub(crate) fn clear_active_on_conflict(&mut self) {
        self.active_allocation = None;
        self.tunnel_local_target = None;
        self.reported_public_readiness = None;
    }

    pub(crate) fn reject(&mut self, reason: RejectionReason) -> AppliedResponseOutcome {
        self.last_rejection = Some(reason.clone());
        AppliedResponseOutcome::Rejected(reason)
    }

    pub(crate) fn prepare_fenced_epoch_and_revisions(
        &mut self,
        response: &HostRouteStateResponse,
    ) -> Result<bool, RejectionReason> {
        self.lease_expires_at = Some(match self.lease_expires_at {
            Some(current) => current.min(response.lease_expires_at),
            None => response.lease_expires_at,
        });
        let epoch_changed = self
            .authority_epoch
            .as_deref()
            .is_some_and(|current| current != response.authority_epoch);
        if epoch_changed {
            self.authority_epoch = Some(response.authority_epoch.clone());
            self.deployment_revision = None;
            self.desired_revision = None;
            self.acknowledged_desired_revision = None;
            self.highest_allocation_generation = 0;
            self.drained_generations_through = 0;
            self.active_allocation = None;
            self.tunnel_local_target = None;
            self.command_fence.clear_for_epoch_change();
        } else if self.authority_epoch.is_none() {
            self.authority_epoch = Some(response.authority_epoch.clone());
        } else {
            if let Some(current_deploy) = self.deployment_revision {
                if response.deployment_revision < current_deploy {
                    return Err(RejectionReason::StaleDeploymentRevision {
                        current: current_deploy,
                        received: response.deployment_revision,
                    });
                }
            }
            if let Some(current_desired) = self.desired_revision {
                if response.desired_revision < current_desired {
                    return Err(RejectionReason::StaleDesiredRevision {
                        current: current_desired,
                        received: response.desired_revision,
                    });
                }
            }
        }
        Ok(epoch_changed)
    }

    pub(crate) fn commit_fenced_idle(&mut self, deployment_revision: u64, desired_revision: u64) {
        self.deployment_revision = Some(deployment_revision);
        self.desired_revision = Some(desired_revision);
        self.command_fence.negotiated = true;
        self.command_fence.pending_ack = None;
        self.clear_hint_if_satisfied(desired_revision);
        self.last_rejection = None;
    }

    pub(crate) fn commit_fenced_applied(
        &mut self,
        deployment_revision: u64,
        desired_revision: u64,
        allocation_generation: u64,
    ) {
        self.deployment_revision = Some(deployment_revision);
        self.desired_revision = Some(desired_revision);
        self.highest_allocation_generation = self
            .highest_allocation_generation
            .max(allocation_generation);
        self.clear_hint_if_satisfied(desired_revision);
        self.last_rejection = None;
    }

    /// Validate and apply a `HostRouteStateResponse` under generation and epoch fencing.
    pub(crate) fn apply_response(
        &mut self,
        response: HostRouteStateResponse,
        now_unix_secs: i64,
        clock_uncertainty: Duration,
    ) -> AppliedResponseOutcome {
        if let Err(error) = response.validate() {
            let reason = RejectionReason::InvalidResponseShape(error.to_string());
            self.last_rejection = Some(reason.clone());
            return AppliedResponseOutcome::Rejected(reason);
        }

        if response.public_forwarder != self.expected_public_forwarder {
            let reason = RejectionReason::ConflictingPublicForwarder {
                expected: self.expected_public_forwarder,
                actual: response.public_forwarder,
            };
            self.active_allocation = None;
            self.reported_public_readiness = None;
            self.last_rejection = Some(reason.clone());
            return AppliedResponseOutcome::Rejected(reason);
        }

        if !lease_is_valid(response.lease_expires_at, now_unix_secs, clock_uncertainty) {
            let reason = RejectionReason::ExpiredLeaseInResponse;
            self.last_rejection = Some(reason.clone());
            return AppliedResponseOutcome::Rejected(reason);
        }

        // Tighten local lease deadline if the server reports an earlier expiry.
        self.lease_expires_at = Some(match self.lease_expires_at {
            Some(current) => current.min(response.lease_expires_at),
            None => response.lease_expires_at,
        });

        let epoch_changed = self
            .authority_epoch
            .as_deref()
            .is_some_and(|current| current != response.authority_epoch);

        if epoch_changed {
            // New authority epoch fences all prior revisions and generations.
            self.authority_epoch = Some(response.authority_epoch.clone());
            self.deployment_revision = None;
            self.desired_revision = None;
            self.acknowledged_desired_revision = None;
            self.highest_allocation_generation = 0;
            self.drained_generations_through = 0;
            self.active_allocation = None;
            self.tunnel_local_target = None;
        } else if self.authority_epoch.is_none() {
            self.authority_epoch = Some(response.authority_epoch.clone());
        } else {
            if let Some(current_deploy) = self.deployment_revision {
                if response.deployment_revision < current_deploy {
                    let reason = RejectionReason::StaleDeploymentRevision {
                        current: current_deploy,
                        received: response.deployment_revision,
                    };
                    self.last_rejection = Some(reason.clone());
                    return AppliedResponseOutcome::Rejected(reason);
                }
            }
            if let Some(current_desired) = self.desired_revision {
                if response.desired_revision < current_desired {
                    let reason = RejectionReason::StaleDesiredRevision {
                        current: current_desired,
                        received: response.desired_revision,
                    };
                    self.last_rejection = Some(reason.clone());
                    return AppliedResponseOutcome::Rejected(reason);
                }
            }
        }

        match response.desired_connector {
            DesiredConnectorState::None => {
                self.deployment_revision = Some(response.deployment_revision);
                self.desired_revision = Some(response.desired_revision);
                self.clear_hint_if_satisfied(response.desired_revision);
                self.last_rejection = None;
                AppliedResponseOutcome::Apply(DesiredStateTransition::StopConnector {
                    desired_revision: response.desired_revision,
                })
            }
            DesiredConnectorState::Tunnel {
                allocation_id,
                allocation_generation,
                binding_revision,
                origin,
                connector_token,
            } => {
                if allocation_generation < self.highest_allocation_generation {
                    let reason = RejectionReason::StaleAllocationGeneration {
                        highest_seen: self.highest_allocation_generation,
                        received: allocation_generation,
                    };
                    self.last_rejection = Some(reason.clone());
                    return AppliedResponseOutcome::Rejected(reason);
                }
                if allocation_generation <= self.drained_generations_through {
                    let reason = RejectionReason::DrainedGenerationResurrection {
                        generation: allocation_generation,
                    };
                    self.last_rejection = Some(reason.clone());
                    return AppliedResponseOutcome::Rejected(reason);
                }

                self.deployment_revision = Some(response.deployment_revision);
                self.desired_revision = Some(response.desired_revision);
                self.highest_allocation_generation = allocation_generation;
                self.clear_hint_if_satisfied(response.desired_revision);
                self.last_rejection = None;
                AppliedResponseOutcome::Apply(DesiredStateTransition::EnsureTunnel {
                    desired_revision: response.desired_revision,
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                    origin,
                    connector_token,
                    epoch_changed,
                })
            }
            DesiredConnectorState::Drain {
                allocation_id,
                allocation_generation,
                binding_revision,
            } => {
                if allocation_generation < self.highest_allocation_generation {
                    let reason = RejectionReason::StaleAllocationGeneration {
                        highest_seen: self.highest_allocation_generation,
                        received: allocation_generation,
                    };
                    self.last_rejection = Some(reason.clone());
                    return AppliedResponseOutcome::Rejected(reason);
                }

                self.deployment_revision = Some(response.deployment_revision);
                self.desired_revision = Some(response.desired_revision);
                self.highest_allocation_generation = allocation_generation;
                self.clear_hint_if_satisfied(response.desired_revision);
                self.last_rejection = None;
                AppliedResponseOutcome::Apply(DesiredStateTransition::DrainTunnel {
                    desired_revision: response.desired_revision,
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                })
            }
        }
    }

    /// A previously acknowledged command can stay unchanged while the public
    /// path or local process has failed. Never reuse a settled Ready ACK then.
    pub(super) fn recheck_ready(&mut self, status: Option<&ManagedConnectorStatus>) {
        if self.reported_public_readiness != Some(RouteReadiness::Ready) {
            return;
        }
        let matching = status.filter(|s| {
            self.active_allocation.as_ref().is_some_and(|binding| {
                !binding.draining
                    && s.allocation_id == binding.allocation_id
                    && s.allocation_generation == binding.allocation_generation
                    && s.binding_revision == binding.binding_revision
            })
        });
        let (readiness, outcome) = match matching.map(|s| &s.health) {
            Some(ConnectorHealth::Ready) => return,
            Some(ConnectorHealth::Starting) => (
                RouteReadiness::Starting,
                ConnectorCommandAckOutcome::Starting,
            ),
            _ => (
                RouteReadiness::Unavailable,
                ConnectorCommandAckOutcome::Unavailable,
            ),
        };
        self.reported_public_readiness = Some(readiness);
        if let Some(ack) = self.command_fence.pending_ack.as_mut() {
            if ack.outcome == ConnectorCommandAckOutcome::Ready {
                ack.outcome = outcome;
            }
        }
    }

    pub(crate) fn record_stopped(&mut self, desired_revision: u64) {
        self.active_allocation = None;
        self.tunnel_local_target = None;
        self.reported_public_readiness = None;
        self.acknowledged_desired_revision = Some(desired_revision);
    }

    pub(crate) fn record_tunnel_status(
        &mut self,
        desired_revision: u64,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
        origin: &str,
        status: Option<&ManagedConnectorStatus>,
    ) {
        self.active_allocation = Some(ActiveAllocationSnapshot {
            allocation_id: allocation_id.to_owned(),
            allocation_generation,
            binding_revision,
            origin: Some(origin.to_owned()),
            draining: false,
        });

        let matching = status.filter(|s| {
            s.allocation_id == allocation_id
                && s.allocation_generation == allocation_generation
                && s.binding_revision == binding_revision
        });

        match matching.map(|s| &s.health) {
            Some(ConnectorHealth::Ready) => {
                self.reported_public_readiness = Some(RouteReadiness::Ready);
                self.acknowledged_desired_revision = Some(desired_revision);
            }
            Some(ConnectorHealth::Starting) => {
                self.reported_public_readiness = Some(RouteReadiness::Starting);
            }
            Some(ConnectorHealth::Stopped | ConnectorHealth::Failed(_)) | None => {
                self.reported_public_readiness = Some(RouteReadiness::Unavailable);
            }
        }
    }

    pub(crate) fn record_draining(
        &mut self,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
    ) {
        self.active_allocation = Some(ActiveAllocationSnapshot {
            allocation_id: allocation_id.to_owned(),
            allocation_generation,
            binding_revision,
            origin: self
                .active_allocation
                .as_ref()
                .and_then(|existing| existing.origin.clone()),
            draining: true,
        });
        self.reported_public_readiness = Some(RouteReadiness::Draining);
    }

    pub(crate) fn record_drain_completed(
        &mut self,
        desired_revision: u64,
        allocation_generation: u64,
    ) {
        self.drained_generations_through =
            self.drained_generations_through.max(allocation_generation);
        self.active_allocation = None;
        self.tunnel_local_target = None;
        self.reported_public_readiness = Some(RouteReadiness::Unavailable);
        self.acknowledged_desired_revision = Some(desired_revision);
    }

    pub(crate) fn record_keep_status(
        &mut self,
        desired_revision: u64,
        command: &ConnectorCommand,
        readiness: RouteReadiness,
    ) {
        self.active_allocation = Some(ActiveAllocationSnapshot {
            allocation_id: command.allocation_id.clone(),
            allocation_generation: command.allocation_generation,
            binding_revision: command.binding_revision,
            origin: self
                .active_allocation
                .as_ref()
                .and_then(|existing| existing.origin.clone()),
            draining: false,
        });
        self.reported_public_readiness = Some(readiness);
        if readiness == RouteReadiness::Ready {
            self.acknowledged_desired_revision = Some(desired_revision);
        }
    }

    pub(crate) fn record_fenced_stop_completed(
        &mut self,
        desired_revision: u64,
        allocation_id: &str,
        binding_revision: u64,
    ) {
        // Tombstone only the retired binding revision (not the entire allocation
        // generation) so a retained allocation can restart on a higher binding revision.
        self.command_fence
            .tombstone_binding(allocation_id, binding_revision);
        self.command_fence.credential_binding = None;
        self.active_allocation = None;
        self.tunnel_local_target = None;
        self.reported_public_readiness = Some(RouteReadiness::Unavailable);
        self.acknowledged_desired_revision = Some(desired_revision);
    }

    pub(crate) fn effective_lease_expires_at(&self) -> Option<i64> {
        self.lease_expires_at
    }

    fn clear_hint_if_satisfied(&mut self, desired_revision: u64) {
        if self
            .pending_hint_revision
            .is_some_and(|hint| hint <= desired_revision)
        {
            self.pending_hint_revision = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeaseSyncResult {
    NoLease,
    Acquired,
    Renewed,
    Replaced,
    LostOrExpired,
}

/// Check whether a Unix-second lease deadline is safely in the future after
/// subtracting conservative clock uncertainty.
pub(crate) fn lease_is_valid(
    lease_expires_at: i64,
    now_unix_secs: i64,
    clock_uncertainty: Duration,
) -> bool {
    let margin = i64::try_from(clock_uncertainty.as_secs()).unwrap_or(i64::MAX);
    lease_expires_at
        .checked_sub(now_unix_secs)
        .is_some_and(|remaining| remaining > margin)
}

/// Compute the remaining safe lease duration, or `None` if expired.
pub(crate) fn remaining_lease_duration(
    lease_expires_at: i64,
    now_unix_secs: i64,
    clock_uncertainty: Duration,
) -> Option<Duration> {
    let margin = i64::try_from(clock_uncertainty.as_secs()).unwrap_or(i64::MAX);
    let remaining = lease_expires_at
        .checked_sub(now_unix_secs)?
        .checked_sub(margin)?;
    (remaining > 0).then(|| Duration::from_secs(remaining as u64))
}

/// Check whether any Tunnel-bound pending or active work blocks draining the
/// specified allocation/binding.
///
/// Direct-bound work (`RouteKind::Direct`) never blocks Tunnel drain.
pub(crate) fn has_blocking_tunnel_activity(
    activities: &[RouteBindingActivity],
    allocation_id: &str,
    binding_revision: u64,
) -> bool {
    activities.iter().any(|activity| {
        activity.kind == RouteKind::Tunnel
            && (activity.pending_count > 0 || activity.active_count > 0)
            && (activity.binding_revision == binding_revision || activity.route_id == allocation_id)
    })
}
