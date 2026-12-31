//! Pure server-side negotiated command-fence state table for Cloudflare
//! `POST /v1/connections/route-state` exchanges.

use std::collections::{HashMap, VecDeque};

use super::super::RouteContractError;
use super::{
    ConnectorCommand, ConnectorCommandAck, ConnectorCommandAckOutcome, ConnectorCommandAction,
    ConnectorRuntimeState, CONNECTOR_COMMAND_FENCE_PROTOCOL_V1,
};

const MAX_TRACKED_NODES: usize = 16_384;
const MAX_RETIRED_ALLOCATIONS_PER_NODE: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NodeFencePhase {
    Idle,
    Running {
        allocation_id: String,
        allocation_generation: u64,
        binding_revision: u64,
        awaiting_resume_epoch: Option<u64>,
    },
    Draining {
        allocation_id: String,
        allocation_generation: u64,
        binding_revision: u64,
        drain_command_epoch: u64,
        cutoff_activity_generation: u64,
    },
    Stopping {
        allocation_id: String,
        allocation_generation: u64,
        binding_revision: u64,
        stop_command_epoch: u64,
    },
    Stopped {
        allocation_id: String,
        allocation_generation: u64,
        binding_revision: u64,
    },
}

#[derive(Debug, Clone)]
pub(super) struct NodeFenceState {
    next_command_epoch: u64,
    last_incarnation: Option<String>,
    pub(super) highest_desired_revision: u64,
    pub(super) active_command: Option<ConnectorCommand>,
    pub(super) phase: NodeFencePhase,
    retired_bindings: HashMap<String, u64>,
}

impl Default for NodeFenceState {
    fn default() -> Self {
        Self {
            next_command_epoch: 1,
            last_incarnation: None,
            highest_desired_revision: 0,
            active_command: None,
            phase: NodeFencePhase::Idle,
            retired_bindings: HashMap::new(),
        }
    }
}

impl NodeFenceState {
    fn alloc_epoch(&mut self) -> Result<u64, RouteContractError> {
        let epoch = self.next_command_epoch;
        self.next_command_epoch =
            epoch
                .checked_add(1)
                .ok_or(RouteContractError::InvalidV1Shape(
                    "Command epoch counter overflowed.",
                ))?;
        Ok(epoch)
    }

    pub(super) fn is_retired(&self, allocation_id: &str, binding_revision: u64) -> bool {
        self.retired_bindings
            .get(allocation_id)
            .is_some_and(|&retired| binding_revision <= retired)
    }

    pub(super) fn tombstone(&mut self, allocation_id: &str, binding_revision: u64) {
        if self.retired_bindings.len() >= MAX_RETIRED_ALLOCATIONS_PER_NODE
            && !self.retired_bindings.contains_key(allocation_id)
        {
            if let Some(oldest_key) = self.retired_bindings.keys().next().cloned() {
                self.retired_bindings.remove(&oldest_key);
            }
        }
        self.retired_bindings
            .entry(allocation_id.to_owned())
            .and_modify(|rev| *rev = (*rev).max(binding_revision))
            .or_insert(binding_revision);
    }

    pub(super) fn sync_incarnation(&mut self, host_incarnation: &str) {
        if self.last_incarnation.as_deref() != Some(host_incarnation) {
            self.last_incarnation = Some(host_incarnation.to_owned());
            self.active_command = None;
            if !matches!(self.phase, NodeFencePhase::Stopped { .. }) {
                self.phase = NodeFencePhase::Idle;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_command(
        &mut self,
        action: ConnectorCommandAction,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
        host_incarnation: &str,
        lease_tag: &str,
    ) -> Result<ConnectorCommand, RouteContractError> {
        let command_epoch = self.alloc_epoch()?;
        let cmd = ConnectorCommand {
            protocol_version: CONNECTOR_COMMAND_FENCE_PROTOCOL_V1,
            action,
            command_epoch,
            allocation_id: allocation_id.to_owned(),
            allocation_generation,
            binding_revision,
            host_incarnation: host_incarnation.to_owned(),
            lease_tag: lease_tag.to_owned(),
        };
        cmd.validate()?;
        self.highest_desired_revision = self.highest_desired_revision.max(binding_revision);
        self.active_command = Some(cmd.clone());
        Ok(cmd)
    }

    pub(super) fn matches_active(
        &self,
        action: ConnectorCommandAction,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
        host_incarnation: &str,
        lease_tag: &str,
    ) -> Option<ConnectorCommand> {
        self.active_command
            .as_ref()
            .filter(|cmd| {
                cmd.action == action
                    && cmd.allocation_id == allocation_id
                    && cmd.allocation_generation == allocation_generation
                    && cmd.binding_revision == binding_revision
                    && cmd.host_incarnation == host_incarnation
                    && cmd.lease_tag == lease_tag
            })
            .cloned()
    }
}

/// Inputs for evaluating a negotiated Host ACK while a binding is `Draining`.
#[derive(Debug, Clone)]
pub struct ServerDrainAckInput<'a> {
    pub authority_epoch: &'a str,
    pub node_id: &'a str,
    pub host_incarnation: &'a str,
    pub lease_tag: &'a str,
    pub allocation_id: &'a str,
    pub allocation_generation: u64,
    pub binding_revision: u64,
    pub store_activity_generation: u64,
    pub store_pending_work: u64,
    pub store_active_work: u64,
    pub ack: Option<&'a ConnectorCommandAck>,
}

/// Decision produced when processing a Host ACK against a `Draining` binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerDrainAckDecision {
    NoAction,
    AbortOnLiveWork {
        activity_generation: u64,
        remaining_work: u64,
    },
    RetireAndIssueStop {
        stop_command: ConnectorCommand,
    },
    ConfirmedStop,
    AlreadyStopped,
}

/// Outcome when issuing the next command for a `Draining` binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerDrainIssueOutcome {
    IssueDrain(ConnectorCommand),
    IssueStop(ConnectorCommand),
    AlreadyStopped { desired_revision: u64 },
}

/// Bounded in-memory command-fence state table keyed by `(authority_epoch, node_id)`.
#[derive(Debug, Default)]
pub struct ServerCommandFenceTable {
    nodes: HashMap<(String, String), NodeFenceState>,
    order: VecDeque<(String, String)>,
}

impl ServerCommandFenceTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_binding_retired(
        &self,
        authority_epoch: &str,
        node_id: &str,
        allocation_id: &str,
        binding_revision: u64,
    ) -> bool {
        self.nodes
            .get(&(authority_epoch.to_owned(), node_id.to_owned()))
            .is_some_and(|state| state.is_retired(allocation_id, binding_revision))
    }

    /// Restore the last durably issued epoch before considering Host input.
    /// A process restart invalidates volatile ACKs without recycling epochs.
    pub fn restore_checkpoint(
        &mut self,
        authority: &str,
        node: &str,
        allocation: &str,
        epoch: u64,
        retired: u64,
    ) {
        let state = self.entry_mut(authority, node);
        state.next_command_epoch = state.next_command_epoch.max(epoch.saturating_add(1));
        if retired > 0 {
            state.tombstone(allocation, retired);
        }
    }

    pub fn matches_running_failure(
        &self,
        authority: &str,
        node: &str,
        lease: &str,
        incarnation: &str,
        ack: Option<&ConnectorCommandAck>,
    ) -> bool {
        let Some(ack) = ack else {
            return false;
        };
        ack.lease_tag == lease
            && ack.host_incarnation == incarnation
            && matches!(
                ack.outcome,
                ConnectorCommandAckOutcome::Unavailable | ConnectorCommandAckOutcome::Starting
            )
            && self
                .nodes
                .get(&(authority.into(), node.into()))
                .and_then(|s| s.active_command.as_ref())
                .is_some_and(|cmd| ack.matches_command(cmd))
    }

    pub fn highest_desired_revision(&self, authority_epoch: &str, node_id: &str) -> u64 {
        self.nodes
            .get(&(authority_epoch.to_owned(), node_id.to_owned()))
            .map_or(0, |s| s.highest_desired_revision)
    }

    pub fn mark_legacy_retired(
        &mut self,
        authority_epoch: &str,
        node_id: &str,
        allocation_id: &str,
        binding_revision: u64,
    ) {
        self.entry_mut(authority_epoch, node_id)
            .tombstone(allocation_id, binding_revision);
    }

    /// Validate a `Run`/`Keep`/`Resume` ACK from a negotiated Host.
    /// Returns `true` when the ACK matches the active command and has `outcome=ready`.
    #[allow(clippy::too_many_arguments)]
    pub fn accept_running_ack(
        &mut self,
        authority_epoch: &str,
        node_id: &str,
        host_incarnation: &str,
        lease_tag: &str,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
        ack: Option<&ConnectorCommandAck>,
    ) -> bool {
        let state = self.entry_mut(authority_epoch, node_id);
        state.sync_incarnation(host_incarnation);
        let (Some(ack), Some(active)) = (ack, &state.active_command) else {
            return false;
        };
        if !matches!(
            active.action,
            ConnectorCommandAction::Run
                | ConnectorCommandAction::Keep
                | ConnectorCommandAction::Resume
        ) || !ack.matches_command(active)
            || ack.host_incarnation != host_incarnation
            || ack.lease_tag != lease_tag
            || ack.allocation_id != allocation_id
            || ack.allocation_generation != allocation_generation
            || ack.binding_revision != binding_revision
        {
            return false;
        }
        if let NodeFencePhase::Running {
            awaiting_resume_epoch,
            ..
        } = &mut state.phase
        {
            if *awaiting_resume_epoch == Some(ack.command_epoch)
                && ack.action == ConnectorCommandAction::Resume
                && ack.outcome == ConnectorCommandAckOutcome::Ready
            {
                *awaiting_resume_epoch = None;
            }
        }
        ack.outcome == ConnectorCommandAckOutcome::Ready
    }

    /// Attempt to issue a secret-free `Keep` (or secret-free `Resume` after an
    /// aborted drain) when the Host reports a matching running connector with credential.
    #[allow(clippy::too_many_arguments)]
    pub fn try_issue_secret_free_keep_or_resume(
        &mut self,
        authority_epoch: &str,
        node_id: &str,
        host_incarnation: &str,
        lease_tag: &str,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
        connector_state: Option<&ConnectorRuntimeState>,
    ) -> Result<Option<ConnectorCommand>, RouteContractError> {
        let state = self.entry_mut(authority_epoch, node_id);
        state.sync_incarnation(host_incarnation);
        if state.is_retired(allocation_id, binding_revision) {
            return Ok(None);
        }
        let Some(rt) = connector_state else {
            return Ok(None);
        };
        if !rt.qualifies_for_keep(
            host_incarnation,
            allocation_id,
            allocation_generation,
            binding_revision,
        ) {
            return Ok(None);
        }

        let needs_resume = matches!(
            &state.phase,
            NodeFencePhase::Draining {
                allocation_id: a,
                binding_revision: r,
                ..
            } if a == allocation_id && *r == binding_revision
        ) || matches!(
            &state.phase,
            NodeFencePhase::Running {
                allocation_id: a,
                binding_revision: r,
                awaiting_resume_epoch: Some(_),
                ..
            } if a == allocation_id && *r == binding_revision
        );
        let action = if needs_resume {
            ConnectorCommandAction::Resume
        } else {
            ConnectorCommandAction::Keep
        };

        if let Some(existing) = state.matches_active(
            action,
            allocation_id,
            allocation_generation,
            binding_revision,
            host_incarnation,
            lease_tag,
        ) {
            return Ok(Some(existing));
        }

        let cmd = state.build_command(
            action,
            allocation_id,
            allocation_generation,
            binding_revision,
            host_incarnation,
            lease_tag,
        )?;
        state.phase = NodeFencePhase::Running {
            allocation_id: allocation_id.to_owned(),
            allocation_generation,
            binding_revision,
            awaiting_resume_epoch: needs_resume.then_some(cmd.command_epoch),
        };
        Ok(Some(cmd))
    }

    /// Issue a `Run` (or `Resume` with token after an aborted drain where Host
    /// lacks the credential) for a `Starting | Ready` binding.
    #[allow(clippy::too_many_arguments)]
    pub fn issue_run_or_resume(
        &mut self,
        authority_epoch: &str,
        node_id: &str,
        host_incarnation: &str,
        lease_tag: &str,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
    ) -> Result<ConnectorCommand, RouteContractError> {
        let state = self.entry_mut(authority_epoch, node_id);
        state.sync_incarnation(host_incarnation);
        if state.is_retired(allocation_id, binding_revision) {
            return Err(RouteContractError::ConflictingMode(
                "Refusing to issue Run for a retired Tunnel binding revision.",
            ));
        }

        let needs_resume = matches!(
            &state.phase,
            NodeFencePhase::Draining {
                allocation_id: a,
                binding_revision: r,
                ..
            } if a == allocation_id && *r == binding_revision
        );
        let action = if needs_resume {
            ConnectorCommandAction::Resume
        } else {
            ConnectorCommandAction::Run
        };

        if let Some(existing) = state.matches_active(
            action,
            allocation_id,
            allocation_generation,
            binding_revision,
            host_incarnation,
            lease_tag,
        ) {
            return Ok(existing);
        }

        let cmd = state.build_command(
            action,
            allocation_id,
            allocation_generation,
            binding_revision,
            host_incarnation,
            lease_tag,
        )?;
        state.phase = NodeFencePhase::Running {
            allocation_id: allocation_id.to_owned(),
            allocation_generation,
            binding_revision,
            awaiting_resume_epoch: needs_resume.then_some(cmd.command_epoch),
        };
        Ok(cmd)
    }

    pub(super) fn entry_mut(
        &mut self,
        authority_epoch: &str,
        node_id: &str,
    ) -> &mut NodeFenceState {
        let key = (authority_epoch.to_owned(), node_id.to_owned());
        if !self.nodes.contains_key(&key) {
            if self.nodes.len() >= MAX_TRACKED_NODES {
                if let Some(oldest) = self.order.pop_front() {
                    self.nodes.remove(&oldest);
                }
            }
            self.order.push_back(key.clone());
            self.nodes.insert(key.clone(), NodeFenceState::default());
        }
        self.nodes.get_mut(&key).expect("just inserted")
    }
}
