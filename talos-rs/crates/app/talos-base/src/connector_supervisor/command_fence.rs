//! Host-side negotiated Cloudflare connector command-fence state and response
//! validation for [`super::ConnectorSupervisor`].

use std::collections::HashMap;
use std::time::Duration;

use talos_types::computer_routes::{
    ConnectorCommand, ConnectorCommandAck, ConnectorCommandAckOutcome, ConnectorCommandAction,
    ConnectorReportedHealth, ConnectorRuntimeState, DesiredConnectorState, HostRouteStateResponse,
    PublicForwarderKind, RouteStateRequestFenceHeaders, RouteStateResponseFenceHeaders,
    CONNECTOR_COMMAND_FENCE_PROTOCOL_V1,
};

use super::state::{
    lease_is_valid, AppliedResponseOutcome, DesiredStateTransition, RejectionReason,
    SupervisorState,
};
use super::{ConnectorHealth, ManagedConnectorStatus};

/// Fenced command transition produced after validating a negotiated
/// `(HostRouteStateResponse, ConnectorCommand)` pair.
#[derive(Clone, PartialEq, Eq)]
pub enum FencedTransition {
    Run {
        desired_revision: u64,
        command: ConnectorCommand,
        origin: String,
        connector_token: String,
        epoch_changed: bool,
    },
    Keep {
        desired_revision: u64,
        command: ConnectorCommand,
    },
    Drain {
        desired_revision: u64,
        command: ConnectorCommand,
    },
    Stop {
        desired_revision: u64,
        command: ConnectorCommand,
    },
    Resume {
        desired_revision: u64,
        command: ConnectorCommand,
        origin_and_token: Option<(String, String)>,
        epoch_changed: bool,
    },
    IdempotentAck {
        desired_revision: u64,
        command: ConnectorCommand,
    },
}

impl std::fmt::Debug for FencedTransition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Run {
                desired_revision,
                command,
                origin,
                connector_token: _,
                epoch_changed,
            } => f
                .debug_struct("Run")
                .field("desired_revision", desired_revision)
                .field("command", command)
                .field("origin", origin)
                .field("connector_token", &"[REDACTED]")
                .field("epoch_changed", epoch_changed)
                .finish(),
            Self::Keep {
                desired_revision,
                command,
            } => f
                .debug_struct("Keep")
                .field("desired_revision", desired_revision)
                .field("command", command)
                .finish(),
            Self::Drain {
                desired_revision,
                command,
            } => f
                .debug_struct("Drain")
                .field("desired_revision", desired_revision)
                .field("command", command)
                .finish(),
            Self::Stop {
                desired_revision,
                command,
            } => f
                .debug_struct("Stop")
                .field("desired_revision", desired_revision)
                .field("command", command)
                .finish(),
            Self::Resume {
                desired_revision,
                command,
                origin_and_token,
                epoch_changed,
            } => f
                .debug_struct("Resume")
                .field("desired_revision", desired_revision)
                .field("command", command)
                .field("has_token", &origin_and_token.is_some())
                .field("epoch_changed", epoch_changed)
                .finish(),
            Self::IdempotentAck {
                desired_revision,
                command,
            } => f
                .debug_struct("IdempotentAck")
                .field("desired_revision", desired_revision)
                .field("command", command)
                .finish(),
        }
    }
}

/// Host-local command-fence state stored inside [`SupervisorState`].
#[derive(Debug, Default, Clone)]
pub(crate) struct HostCommandFenceState {
    pub(crate) negotiated: bool,
    pub(crate) last_command_epoch: u64,
    pub(crate) active_command: Option<ConnectorCommand>,
    pub(crate) pending_ack: Option<ConnectorCommandAck>,
    pub(crate) retired_bindings: HashMap<String, u64>,
    pub(crate) credential_binding: Option<(String, u64, u64)>,
}

impl HostCommandFenceState {
    pub(crate) fn clear_all(&mut self) {
        self.negotiated = false;
        self.last_command_epoch = 0;
        self.active_command = None;
        self.pending_ack = None;
        self.retired_bindings.clear();
        self.credential_binding = None;
    }

    pub(crate) fn clear_for_epoch_change(&mut self) {
        self.last_command_epoch = 0;
        self.active_command = None;
        self.pending_ack = None;
        self.retired_bindings.clear();
        self.credential_binding = None;
    }

    pub(crate) fn is_binding_retired(&self, allocation_id: &str, binding_revision: u64) -> bool {
        self.retired_bindings
            .get(allocation_id)
            .is_some_and(|&retired| binding_revision <= retired)
    }

    pub(crate) fn tombstone_binding(&mut self, allocation_id: &str, binding_revision: u64) {
        self.retired_bindings
            .entry(allocation_id.to_owned())
            .and_modify(|rev| *rev = (*rev).max(binding_revision))
            .or_insert(binding_revision);
    }

    pub(crate) fn has_credential_for(
        &self,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
    ) -> bool {
        self.credential_binding
            .as_ref()
            .is_some_and(|(id, gen, rev)| {
                id == allocation_id && *gen == allocation_generation && *rev == binding_revision
            })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn validate_and_plan(
        &mut self,
        command: ConnectorCommand,
        desired_revision: u64,
        desired_connector: DesiredConnectorState,
        expected_incarnation: &str,
        expected_lease_tag: &str,
        highest_allocation_generation: u64,
        epoch_changed: bool,
    ) -> Result<FencedTransition, RejectionReason> {
        if let Err(err) = command.validate() {
            return Err(RejectionReason::InvalidResponseShape(err.to_string()));
        }
        if command.host_incarnation != expected_incarnation
            || command.lease_tag != expected_lease_tag
        {
            return Err(RejectionReason::CommandIdentityMismatch);
        }

        if !epoch_changed && command.command_epoch < self.last_command_epoch {
            return Err(RejectionReason::StaleCommandEpoch {
                current: self.last_command_epoch,
                received: command.command_epoch,
            });
        }

        if !epoch_changed && command.command_epoch == self.last_command_epoch {
            if self.active_command.as_ref() != Some(&command) {
                return Err(RejectionReason::StaleCommandEpoch {
                    current: self.last_command_epoch,
                    received: command.command_epoch,
                });
            }
            if self.has_settled_ack_for(&command) {
                return Ok(FencedTransition::IdempotentAck {
                    desired_revision,
                    command,
                });
            }
            // Previous execution of this exact command epoch failed, withheld its
            // ACK, or is still Starting/Unavailable: fall through to resample/retry.
        }

        if command.allocation_generation < highest_allocation_generation {
            return Err(RejectionReason::StaleAllocationGeneration {
                highest_seen: highest_allocation_generation,
                received: command.allocation_generation,
            });
        }

        if matches!(
            command.action,
            ConnectorCommandAction::Run
                | ConnectorCommandAction::Keep
                | ConnectorCommandAction::Resume
        ) && self.is_binding_retired(&command.allocation_id, command.binding_revision)
        {
            return Err(RejectionReason::RetiredBindingRevision {
                allocation_id: command.allocation_id,
                binding_revision: command.binding_revision,
            });
        }

        let transition = match (command.action, desired_connector) {
            (
                ConnectorCommandAction::Run,
                DesiredConnectorState::Tunnel {
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                    origin,
                    connector_token,
                },
            ) => {
                if allocation_id != command.allocation_id
                    || allocation_generation != command.allocation_generation
                    || binding_revision != command.binding_revision
                {
                    return Err(RejectionReason::CommandIdentityMismatch);
                }
                FencedTransition::Run {
                    desired_revision,
                    command: command.clone(),
                    origin,
                    connector_token,
                    epoch_changed,
                }
            }
            (ConnectorCommandAction::Keep, DesiredConnectorState::None) => FencedTransition::Keep {
                desired_revision,
                command: command.clone(),
            },
            (
                ConnectorCommandAction::Drain,
                DesiredConnectorState::Drain {
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                },
            ) => {
                if allocation_id != command.allocation_id
                    || allocation_generation != command.allocation_generation
                    || binding_revision != command.binding_revision
                {
                    return Err(RejectionReason::CommandIdentityMismatch);
                }
                FencedTransition::Drain {
                    desired_revision,
                    command: command.clone(),
                }
            }
            (ConnectorCommandAction::Stop, DesiredConnectorState::None) => FencedTransition::Stop {
                desired_revision,
                command: command.clone(),
            },
            (ConnectorCommandAction::Resume, DesiredConnectorState::None) => {
                FencedTransition::Resume {
                    desired_revision,
                    command: command.clone(),
                    origin_and_token: None,
                    epoch_changed,
                }
            }
            (
                ConnectorCommandAction::Resume,
                DesiredConnectorState::Tunnel {
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                    origin,
                    connector_token,
                },
            ) => {
                if allocation_id != command.allocation_id
                    || allocation_generation != command.allocation_generation
                    || binding_revision != command.binding_revision
                {
                    return Err(RejectionReason::CommandIdentityMismatch);
                }
                FencedTransition::Resume {
                    desired_revision,
                    command: command.clone(),
                    origin_and_token: Some((origin, connector_token)),
                    epoch_changed,
                }
            }
            _ => {
                return Err(RejectionReason::InvalidResponseShape(
                    "Connector command action does not match desiredConnector body.".to_owned(),
                ));
            }
        };

        self.negotiated = true;
        self.last_command_epoch = command.command_epoch;
        self.active_command = Some(command);
        Ok(transition)
    }

    fn has_settled_ack_for(&self, command: &ConnectorCommand) -> bool {
        let Some(ack) = self.pending_ack.as_ref() else {
            return false;
        };
        if !ack.matches_command(command) {
            return false;
        }
        match command.action {
            ConnectorCommandAction::Stop => ack.outcome == ConnectorCommandAckOutcome::Stopped,
            ConnectorCommandAction::Drain => matches!(
                ack.outcome,
                ConnectorCommandAckOutcome::DrainedZero | ConnectorCommandAckOutcome::AbortedActive
            ),
            ConnectorCommandAction::Run
            | ConnectorCommandAction::Keep
            | ConnectorCommandAction::Resume => ack.outcome == ConnectorCommandAckOutcome::Ready,
        }
    }

    pub(crate) fn build_request_headers(
        &self,
        host_incarnation: &str,
        current_lease_tag: &str,
        connector_status: Option<&ManagedConnectorStatus>,
    ) -> RouteStateRequestFenceHeaders {
        let command_ack = self
            .pending_ack
            .as_ref()
            .filter(|ack| {
                ack.host_incarnation == host_incarnation && ack.lease_tag == current_lease_tag
            })
            .cloned();
        let connector_state = connector_status.and_then(|status| {
            let health = match status.health {
                ConnectorHealth::Starting => ConnectorReportedHealth::Starting,
                ConnectorHealth::Ready => ConnectorReportedHealth::Ready,
                ConnectorHealth::Stopped => ConnectorReportedHealth::Stopped,
                ConnectorHealth::Failed(_) => ConnectorReportedHealth::Failed,
            };
            let has_credential = self.has_credential_for(
                &status.allocation_id,
                status.allocation_generation,
                status.binding_revision,
            );
            let state = ConnectorRuntimeState {
                protocol_version: CONNECTOR_COMMAND_FENCE_PROTOCOL_V1,
                allocation_id: status.allocation_id.clone(),
                allocation_generation: status.allocation_generation,
                binding_revision: status.binding_revision,
                host_incarnation: host_incarnation.to_owned(),
                has_credential,
                health,
            };
            state.validate().ok().map(|()| state)
        });
        RouteStateRequestFenceHeaders {
            protocol_version: Some(CONNECTOR_COMMAND_FENCE_PROTOCOL_V1),
            command_ack,
            connector_state,
        }
    }
}

/// Validate and apply a `HostRouteStateResponse` alongside optional negotiated
/// command-fence headers. Falls back to legacy pilot behavior when fence headers
/// are absent and `require_command_fence` is `false`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_response_with_fence(
    state: &mut SupervisorState,
    response: HostRouteStateResponse,
    fence_headers: RouteStateResponseFenceHeaders,
    expected_incarnation: &str,
    expected_lease_tag: &str,
    command_fence_enabled: bool,
    require_command_fence: bool,
    now_unix_secs: i64,
    clock_uncertainty: Duration,
) -> AppliedResponseOutcome {
    if state.host_incarnation() != Some(expected_incarnation) {
        return state.reject(RejectionReason::StaleOwnership);
    }

    let has_fence = fence_headers.protocol_version.is_some() || fence_headers.command.is_some();
    if !has_fence {
        if state.command_fence.negotiated
            && state.expected_public_forwarder() == PublicForwarderKind::Cloudflare
        {
            return state.reject(RejectionReason::CommandFenceDowngrade);
        }
        if require_command_fence
            && state.expected_public_forwarder() == PublicForwarderKind::Cloudflare
            && !matches!(response.desired_connector, DesiredConnectorState::None)
        {
            return state.reject(RejectionReason::MissingRequiredCommandFence);
        }
        return state.apply_response(response, now_unix_secs, clock_uncertainty);
    }

    if !command_fence_enabled && !require_command_fence {
        return state.reject(RejectionReason::InvalidResponseShape(
            "Received command-fence headers while command-fence capability is disabled.".to_owned(),
        ));
    }
    if fence_headers.protocol_version != Some(CONNECTOR_COMMAND_FENCE_PROTOCOL_V1) {
        return state.reject(RejectionReason::InvalidResponseShape(
            "Unsupported or missing command-fence protocol version header.".to_owned(),
        ));
    }

    if let Err(error) = response.validate() {
        return state.reject(RejectionReason::InvalidResponseShape(error.to_string()));
    }
    if response.public_forwarder != state.expected_public_forwarder() {
        state.clear_active_on_conflict();
        return state.reject(RejectionReason::ConflictingPublicForwarder {
            expected: state.expected_public_forwarder(),
            actual: response.public_forwarder,
        });
    }
    if state.expected_public_forwarder() != PublicForwarderKind::Cloudflare {
        return state.reject(RejectionReason::InvalidResponseShape(
            "Connector command fence headers are only valid for Cloudflare mode.".to_owned(),
        ));
    }
    if !lease_is_valid(response.lease_expires_at, now_unix_secs, clock_uncertainty) {
        return state.reject(RejectionReason::ExpiredLeaseInResponse);
    }

    // Stage epoch rollover and lease changes until the body AND the
    // out-of-band command have passed identity and replay checks.
    let mut candidate = state.clone();
    let epoch_changed = match candidate.prepare_fenced_epoch_and_revisions(&response) {
        Ok(changed) => changed,
        Err(reason) => return state.reject(reason),
    };

    let Some(command) = fence_headers.command else {
        if !matches!(response.desired_connector, DesiredConnectorState::None) {
            return state.reject(RejectionReason::InvalidResponseShape(
                "Negotiated Cloudflare response omitted command header for non-None state."
                    .to_owned(),
            ));
        }
        candidate.commit_fenced_idle(response.deployment_revision, response.desired_revision);
        *state = candidate;
        return AppliedResponseOutcome::Apply(DesiredStateTransition::StopConnector {
            desired_revision: response.desired_revision,
        });
    };

    if let DesiredConnectorState::Tunnel {
        allocation_id,
        allocation_generation,
        binding_revision,
        origin,
        ..
    } = &response.desired_connector
    {
        if candidate
            .snapshot()
            .active_allocation
            .as_ref()
            .is_some_and(|active| {
                active.allocation_id == *allocation_id
                    && active.allocation_generation == *allocation_generation
                    && active.binding_revision == *binding_revision
                    && active
                        .origin
                        .as_ref()
                        .is_some_and(|previous| previous != origin)
            })
        {
            return state.reject(RejectionReason::CommandIdentityMismatch);
        }
    }
    let highest_gen = candidate.highest_allocation_generation();
    match candidate.command_fence.validate_and_plan(
        command,
        response.desired_revision,
        response.desired_connector,
        expected_incarnation,
        expected_lease_tag,
        highest_gen,
        epoch_changed,
    ) {
        Ok(transition) => {
            let gen = match &transition {
                FencedTransition::Run { command, .. }
                | FencedTransition::Keep { command, .. }
                | FencedTransition::Drain { command, .. }
                | FencedTransition::Stop { command, .. }
                | FencedTransition::Resume { command, .. }
                | FencedTransition::IdempotentAck { command, .. } => command.allocation_generation,
            };
            candidate.commit_fenced_applied(
                response.deployment_revision,
                response.desired_revision,
                gen,
            );
            *state = candidate;
            AppliedResponseOutcome::ApplyFenced(transition)
        }
        Err(reason) => state.reject(reason),
    }
}
