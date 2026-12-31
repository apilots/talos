//! Drain/Stop/Resume server-side command-fence transitions for
//! [`super::ServerCommandFenceTable`].

use super::super::{DesiredConnectorState, RouteContractError};
use super::server::{
    NodeFencePhase, ServerCommandFenceTable, ServerDrainAckDecision, ServerDrainAckInput,
    ServerDrainIssueOutcome,
};
use super::{
    ConnectorCommand, ConnectorCommandAckOutcome, ConnectorCommandAction, ConnectorReportedHealth,
    ConnectorRuntimeState, RouteStateResponseFenceHeaders,
};

/// Borrowed Host identity and epoch context for server-side command-fence calls.
#[derive(Debug, Clone, Copy)]
pub struct FencedHostContext<'a> {
    pub authority_epoch: &'a str,
    pub node_id: &'a str,
    pub host_incarnation: &'a str,
    pub lease_tag: &'a str,
}

/// Desired Tunnel outcome from the lifecycle manager for final fenced wrapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FencedDesiredTunnel {
    Run {
        revision: u64,
        generation: u64,
        allocation_id: String,
        origin: String,
        connector_token: String,
    },
    Drain {
        revision: u64,
        generation: u64,
        allocation_id: String,
    },
    None,
}

/// Narrow snapshot of a persisted Tunnel binding for fast-path negotiated resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FencedBindingSnapshot {
    Active {
        allocation_id: String,
        revision: u64,
        generation: u64,
    },
    Draining {
        allocation_id: String,
        revision: u64,
        generation: u64,
        activity_generation: u64,
    },
    RetiredOrNone,
}

impl ServerDrainIssueOutcome {
    pub fn into_route_state_parts(
        self,
        allocation_id: String,
        revision: u64,
        generation: u64,
    ) -> (u64, DesiredConnectorState, RouteStateResponseFenceHeaders) {
        match self {
            Self::IssueDrain(cmd) => (
                revision,
                DesiredConnectorState::Drain {
                    allocation_id,
                    allocation_generation: generation,
                    binding_revision: revision,
                },
                RouteStateResponseFenceHeaders::v1(Some(cmd)),
            ),
            Self::IssueStop(cmd) => (
                revision,
                DesiredConnectorState::None,
                RouteStateResponseFenceHeaders::v1(Some(cmd)),
            ),
            Self::AlreadyStopped { desired_revision } => (
                desired_revision,
                DesiredConnectorState::None,
                RouteStateResponseFenceHeaders::v1(None),
            ),
        }
    }
}

impl ServerCommandFenceTable {
    /// Process a negotiated Host ACK while the binding is in `RouteBindingState::Draining`.
    pub fn process_draining_ack(
        &mut self,
        input: ServerDrainAckInput<'_>,
    ) -> Result<ServerDrainAckDecision, RouteContractError> {
        let state = self.entry_mut(input.authority_epoch, input.node_id);
        state.sync_incarnation(input.host_incarnation);
        let Some(ack) = input.ack else {
            return Ok(ServerDrainAckDecision::NoAction);
        };

        match state.phase.clone() {
            NodeFencePhase::Draining {
                allocation_id,
                allocation_generation,
                binding_revision,
                drain_command_epoch,
                cutoff_activity_generation,
            } => {
                let Some(active) = state.active_command.clone() else {
                    return Ok(ServerDrainAckDecision::NoAction);
                };
                if active.action != ConnectorCommandAction::Drain
                    || active.command_epoch != drain_command_epoch
                    || allocation_id != input.allocation_id
                    || allocation_generation != input.allocation_generation
                    || binding_revision != input.binding_revision
                    || !ack.matches_command(&active)
                    || ack.host_incarnation != input.host_incarnation
                    || ack.lease_tag != input.lease_tag
                    || ack.admission_fenced != Some(true)
                {
                    return Ok(ServerDrainAckDecision::NoAction);
                }

                let ack_act_gen = ack.activity_generation.unwrap_or(0);
                let remaining = u64::from(ack.pending_count.unwrap_or(0))
                    .saturating_add(u64::from(ack.active_count.unwrap_or(0)));

                match ack.outcome {
                    ConnectorCommandAckOutcome::AbortedActive if remaining > 0 => {
                        Ok(ServerDrainAckDecision::AbortOnLiveWork {
                            activity_generation: ack_act_gen,
                            remaining_work: remaining,
                        })
                    }
                    ConnectorCommandAckOutcome::DrainedZero if remaining == 0 => {
                        if ack_act_gen < cutoff_activity_generation
                            || ack_act_gen < input.store_activity_generation
                            || input.store_pending_work > 0
                            || input.store_active_work > 0
                        {
                            return Ok(ServerDrainAckDecision::NoAction);
                        }
                        state.tombstone(input.allocation_id, input.binding_revision);
                        let stop_command = state.build_command(
                            ConnectorCommandAction::Stop,
                            input.allocation_id,
                            input.allocation_generation,
                            input.binding_revision,
                            input.host_incarnation,
                            input.lease_tag,
                        )?;
                        state.phase = NodeFencePhase::Stopping {
                            allocation_id: input.allocation_id.to_owned(),
                            allocation_generation: input.allocation_generation,
                            binding_revision: input.binding_revision,
                            stop_command_epoch: stop_command.command_epoch,
                        };
                        Ok(ServerDrainAckDecision::RetireAndIssueStop { stop_command })
                    }
                    _ => Ok(ServerDrainAckDecision::NoAction),
                }
            }
            NodeFencePhase::Stopping {
                allocation_id,
                allocation_generation,
                binding_revision,
                stop_command_epoch,
            } => {
                let Some(active) = state.active_command.clone() else {
                    return Ok(ServerDrainAckDecision::NoAction);
                };
                if active.action == ConnectorCommandAction::Stop
                    && active.command_epoch == stop_command_epoch
                    && allocation_id == input.allocation_id
                    && allocation_generation == input.allocation_generation
                    && binding_revision == input.binding_revision
                    && ack.outcome == ConnectorCommandAckOutcome::Stopped
                    && ack.matches_command(&active)
                    && ack.host_incarnation == input.host_incarnation
                    && ack.lease_tag == input.lease_tag
                {
                    state.phase = NodeFencePhase::Stopped {
                        allocation_id,
                        allocation_generation,
                        binding_revision,
                    };
                    state.active_command = None;
                    return Ok(ServerDrainAckDecision::ConfirmedStop);
                }
                Ok(ServerDrainAckDecision::NoAction)
            }
            NodeFencePhase::Stopped {
                allocation_id,
                allocation_generation,
                binding_revision,
            } if ack.action == ConnectorCommandAction::Stop
                && ack.outcome == ConnectorCommandAckOutcome::Stopped
                && ack.allocation_id == allocation_id
                && ack.allocation_generation == allocation_generation
                && ack.binding_revision == binding_revision =>
            {
                Ok(ServerDrainAckDecision::AlreadyStopped)
            }
            _ => Ok(ServerDrainAckDecision::NoAction),
        }
    }

    /// Issue or idempotently reuse the current command for a `Draining` binding.
    #[allow(clippy::too_many_arguments)]
    pub fn issue_for_draining(
        &mut self,
        authority_epoch: &str,
        node_id: &str,
        host_incarnation: &str,
        lease_tag: &str,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
        store_activity_generation: u64,
    ) -> Result<ServerDrainIssueOutcome, RouteContractError> {
        let state = self.entry_mut(authority_epoch, node_id);
        state.sync_incarnation(host_incarnation);
        state.highest_desired_revision = state.highest_desired_revision.max(binding_revision);

        if state.is_retired(allocation_id, binding_revision)
            && !matches!(
                state.phase,
                NodeFencePhase::Stopped { .. } | NodeFencePhase::Stopping { .. }
            )
        {
            state.phase = NodeFencePhase::Stopping {
                allocation_id: allocation_id.into(),
                allocation_generation,
                binding_revision,
                stop_command_epoch: 0,
            };
        }
        match &state.phase {
            NodeFencePhase::Stopped {
                allocation_id: stopped_alloc,
                binding_revision: stopped_rev,
                ..
            } if stopped_alloc == allocation_id && *stopped_rev == binding_revision => {
                return Ok(ServerDrainIssueOutcome::AlreadyStopped {
                    desired_revision: state.highest_desired_revision,
                });
            }
            NodeFencePhase::Stopping {
                allocation_id: stopping_alloc,
                allocation_generation: stopping_gen,
                binding_revision: stopping_rev,
                ..
            } if stopping_alloc == allocation_id
                && *stopping_gen == allocation_generation
                && *stopping_rev == binding_revision =>
            {
                if let Some(existing) = state.matches_active(
                    ConnectorCommandAction::Stop,
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                    host_incarnation,
                    lease_tag,
                ) {
                    return Ok(ServerDrainIssueOutcome::IssueStop(existing));
                }
                let stop = state.build_command(
                    ConnectorCommandAction::Stop,
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                    host_incarnation,
                    lease_tag,
                )?;
                state.phase = NodeFencePhase::Stopping {
                    allocation_id: allocation_id.to_owned(),
                    allocation_generation,
                    binding_revision,
                    stop_command_epoch: stop.command_epoch,
                };
                return Ok(ServerDrainIssueOutcome::IssueStop(stop));
            }
            NodeFencePhase::Draining {
                allocation_id: draining_alloc,
                allocation_generation: draining_gen,
                binding_revision: draining_rev,
                ..
            } if draining_alloc == allocation_id
                && *draining_gen == allocation_generation
                && *draining_rev == binding_revision =>
            {
                if let Some(existing) = state.matches_active(
                    ConnectorCommandAction::Drain,
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                    host_incarnation,
                    lease_tag,
                ) {
                    return Ok(ServerDrainIssueOutcome::IssueDrain(existing));
                }
            }
            _ => {}
        }

        let drain = state.build_command(
            ConnectorCommandAction::Drain,
            allocation_id,
            allocation_generation,
            binding_revision,
            host_incarnation,
            lease_tag,
        )?;
        state.phase = NodeFencePhase::Draining {
            allocation_id: allocation_id.to_owned(),
            allocation_generation,
            binding_revision,
            drain_command_epoch: drain.command_epoch,
            cutoff_activity_generation: store_activity_generation,
        };
        Ok(ServerDrainIssueOutcome::IssueDrain(drain))
    }

    /// When no active binding exists in the store (`None` or `Retired`), issue a
    /// `Stop` command if the Host still reports a running connector.
    pub fn issue_stop_if_running(
        &mut self,
        authority_epoch: &str,
        node_id: &str,
        host_incarnation: &str,
        lease_tag: &str,
        connector_state: Option<&ConnectorRuntimeState>,
    ) -> Result<(u64, Option<ConnectorCommand>), RouteContractError> {
        let state = self.entry_mut(authority_epoch, node_id);
        state.sync_incarnation(host_incarnation);
        if let Some(rt) = connector_state.filter(|rt| {
            rt.host_incarnation == host_incarnation
                && matches!(
                    rt.health,
                    ConnectorReportedHealth::Starting | ConnectorReportedHealth::Ready
                )
        }) {
            state.tombstone(&rt.allocation_id, rt.binding_revision);
            if let Some(existing) = state.matches_active(
                ConnectorCommandAction::Stop,
                &rt.allocation_id,
                rt.allocation_generation,
                rt.binding_revision,
                host_incarnation,
                lease_tag,
            ) {
                return Ok((state.highest_desired_revision, Some(existing)));
            }
            let stop = state.build_command(
                ConnectorCommandAction::Stop,
                &rt.allocation_id,
                rt.allocation_generation,
                rt.binding_revision,
                host_incarnation,
                lease_tag,
            )?;
            state.phase = NodeFencePhase::Stopping {
                allocation_id: rt.allocation_id.clone(),
                allocation_generation: rt.allocation_generation,
                binding_revision: rt.binding_revision,
                stop_command_epoch: stop.command_epoch,
            };
            return Ok((state.highest_desired_revision, Some(stop)));
        }
        state.active_command = None;
        Ok((state.highest_desired_revision, None))
    }

    /// Fast-path negotiated resolution requiring zero credential lookups or provider I/O.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_fast_path(
        &mut self,
        authority_epoch: &str,
        node_id: &str,
        host_incarnation: &str,
        lease_tag: &str,
        snapshot: FencedBindingSnapshot,
        connector_state: Option<&ConnectorRuntimeState>,
    ) -> Result<
        Option<(u64, DesiredConnectorState, RouteStateResponseFenceHeaders)>,
        RouteContractError,
    > {
        match snapshot {
            FencedBindingSnapshot::Active {
                generation,
                allocation_id,
                revision,
            } => Ok(self
                .try_issue_secret_free_keep_or_resume(
                    authority_epoch,
                    node_id,
                    host_incarnation,
                    lease_tag,
                    &allocation_id,
                    generation,
                    revision,
                    connector_state,
                )?
                .map(|cmd| {
                    (
                        revision,
                        DesiredConnectorState::None,
                        RouteStateResponseFenceHeaders::v1(Some(cmd)),
                    )
                })),
            FencedBindingSnapshot::Draining {
                generation,
                allocation_id,
                revision,
                activity_generation,
            } => Ok(Some(
                self.issue_for_draining(
                    authority_epoch,
                    node_id,
                    host_incarnation,
                    lease_tag,
                    &allocation_id,
                    generation,
                    revision,
                    activity_generation,
                )?
                .into_route_state_parts(allocation_id, revision, generation),
            )),
            FencedBindingSnapshot::RetiredOrNone => {
                let (rev, stop_cmd) = self.issue_stop_if_running(
                    authority_epoch,
                    node_id,
                    host_incarnation,
                    lease_tag,
                    connector_state,
                )?;
                Ok(Some((
                    rev,
                    DesiredConnectorState::None,
                    RouteStateResponseFenceHeaders::v1(stop_cmd),
                )))
            }
        }
    }

    /// Wrap a manager-returned `FencedDesiredTunnel` into route-state response
    /// parts, issuing a checked monotonic command when `negotiated` is true.
    pub fn wrap_final_desired(
        &mut self,
        ctx: FencedHostContext<'_>,
        negotiated: bool,
        desired: FencedDesiredTunnel,
    ) -> Result<(u64, DesiredConnectorState, RouteStateResponseFenceHeaders), RouteContractError>
    {
        Ok(match desired {
            FencedDesiredTunnel::Run {
                generation,
                revision,
                allocation_id,
                origin,
                connector_token,
            } => {
                let fence = if negotiated {
                    let cmd = self.issue_run_or_resume(
                        ctx.authority_epoch,
                        ctx.node_id,
                        ctx.host_incarnation,
                        ctx.lease_tag,
                        &allocation_id,
                        generation,
                        revision,
                    )?;
                    RouteStateResponseFenceHeaders::v1(Some(cmd))
                } else {
                    RouteStateResponseFenceHeaders::default()
                };
                (
                    revision,
                    DesiredConnectorState::Tunnel {
                        allocation_id,
                        allocation_generation: generation,
                        binding_revision: revision,
                        origin,
                        connector_token,
                    },
                    fence,
                )
            }
            FencedDesiredTunnel::Drain {
                generation,
                revision,
                allocation_id,
            } if negotiated => self
                .issue_for_draining(
                    ctx.authority_epoch,
                    ctx.node_id,
                    ctx.host_incarnation,
                    ctx.lease_tag,
                    &allocation_id,
                    generation,
                    revision,
                    0,
                )?
                .into_route_state_parts(allocation_id, revision, generation),
            FencedDesiredTunnel::Drain {
                generation,
                revision,
                allocation_id,
            } => (
                revision,
                DesiredConnectorState::Drain {
                    allocation_id,
                    allocation_generation: generation,
                    binding_revision: revision,
                },
                RouteStateResponseFenceHeaders::default(),
            ),
            FencedDesiredTunnel::None if negotiated => (
                self.highest_desired_revision(ctx.authority_epoch, ctx.node_id),
                DesiredConnectorState::None,
                RouteStateResponseFenceHeaders::v1(None),
            ),
            FencedDesiredTunnel::None => (
                0,
                DesiredConnectorState::None,
                RouteStateResponseFenceHeaders::default(),
            ),
        })
    }
}
