//! Mandatory Cloudflare connector command-fence protocol (v1).
//!
//! Carried via strictly validated, bounded HTTP headers on existing
//! `POST /v1/connections/route-state` exchanges so v1 JSON DTO shapes remain
//! unchanged while every Cloudflare connector command is monotonically fenced.

mod codec;
mod server;
mod server_drain;

use super::RouteContractError;

pub use codec::{compute_lease_tag, parse_command_fence_version_header};
pub use server::{
    ServerCommandFenceTable, ServerDrainAckDecision, ServerDrainAckInput, ServerDrainIssueOutcome,
};
pub use server_drain::{FencedBindingSnapshot, FencedDesiredTunnel, FencedHostContext};

/// Supported v1 protocol version for the negotiated connector command-fence extension.
pub const CONNECTOR_COMMAND_FENCE_PROTOCOL_V1: u32 = 1;

/// Opt-in version header sent by fence-capable Hosts and echoed by fence-capable
/// Cloudflare Control servers on `POST /v1/connections/route-state`.
pub const HEADER_ROUTE_COMMAND_FENCE_VERSION: &str = "x-talos-route-command-fence";

/// Server -> Host command header on `POST /v1/connections/route-state`.
pub const HEADER_ROUTE_COMMAND: &str = "x-talos-route-command";

/// Host -> Server command acknowledgement header on `POST /v1/connections/route-state`.
pub const HEADER_ROUTE_COMMAND_ACK: &str = "x-talos-route-command-ack";

/// Host -> Server running connector state header for secret-free `Keep` matching.
pub const HEADER_ROUTE_CONNECTOR_STATE: &str = "x-talos-route-connector-state";

/// Maximum accepted byte length for any command-fence header value.
pub const MAX_COMMAND_FENCE_HEADER_BYTES: usize = 512;

/// Maximum accepted byte length for an `allocation_id` or `host_incarnation` token.
pub const MAX_COMMAND_FENCE_ID_BYTES: usize = 128;

/// Exact lowercase hex length of the non-secret lease tag (64-bit SHA-256 prefix).
pub const LEASE_TAG_HEX_LEN: usize = 16;

/// Negotiated Cloudflare connector command action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectorCommandAction {
    Run,
    Keep,
    Drain,
    Stop,
    Resume,
}

impl ConnectorCommandAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Keep => "keep",
            Self::Drain => "drain",
            Self::Stop => "stop",
            Self::Resume => "resume",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, RouteContractError> {
        match raw {
            "run" => Ok(Self::Run),
            "keep" => Ok(Self::Keep),
            "drain" => Ok(Self::Drain),
            "stop" => Ok(Self::Stop),
            "resume" => Ok(Self::Resume),
            _ => Err(RouteContractError::InvalidV1Shape(
                "Unsupported connector command action.",
            )),
        }
    }
}

/// Host acknowledgement outcome for a negotiated connector command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectorCommandAckOutcome {
    Ready,
    Starting,
    Unavailable,
    DrainedZero,
    AbortedActive,
    Stopped,
}

impl ConnectorCommandAckOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Starting => "starting",
            Self::Unavailable => "unavailable",
            Self::DrainedZero => "drained_zero",
            Self::AbortedActive => "aborted_active",
            Self::Stopped => "stopped",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, RouteContractError> {
        match raw {
            "ready" => Ok(Self::Ready),
            "starting" => Ok(Self::Starting),
            "unavailable" => Ok(Self::Unavailable),
            "drained_zero" => Ok(Self::DrainedZero),
            "aborted_active" => Ok(Self::AbortedActive),
            "stopped" => Ok(Self::Stopped),
            _ => Err(RouteContractError::InvalidV1Shape(
                "Unsupported connector command ACK outcome.",
            )),
        }
    }
}

/// Reported health of the Host's currently running connector instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectorReportedHealth {
    Starting,
    Ready,
    Stopped,
    Failed,
}

impl ConnectorReportedHealth {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, RouteContractError> {
        match raw {
            "starting" => Ok(Self::Starting),
            "ready" => Ok(Self::Ready),
            "stopped" => Ok(Self::Stopped),
            "failed" => Ok(Self::Failed),
            _ => Err(RouteContractError::InvalidV1Shape(
                "Unsupported connector reported health value.",
            )),
        }
    }
}

/// Server -> Host fenced command metadata carried in [`HEADER_ROUTE_COMMAND`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorCommand {
    pub protocol_version: u32,
    pub action: ConnectorCommandAction,
    pub command_epoch: u64,
    pub allocation_id: String,
    pub allocation_generation: u64,
    pub binding_revision: u64,
    pub host_incarnation: String,
    pub lease_tag: String,
}

impl ConnectorCommand {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.protocol_version != CONNECTOR_COMMAND_FENCE_PROTOCOL_V1 {
            return Err(RouteContractError::IncompatibleVersion);
        }
        if self.command_epoch == 0 || self.allocation_generation == 0 || self.binding_revision == 0
        {
            return Err(RouteContractError::InvalidV1Shape(
                "Connector command epoch, generation and binding revision must be positive.",
            ));
        }
        validate_token_id(&self.allocation_id)?;
        validate_token_id(&self.host_incarnation)?;
        validate_lease_tag(&self.lease_tag)?;
        Ok(())
    }
}

/// Host -> Server command acknowledgement metadata carried in [`HEADER_ROUTE_COMMAND_ACK`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorCommandAck {
    pub protocol_version: u32,
    pub action: ConnectorCommandAction,
    pub command_epoch: u64,
    pub allocation_id: String,
    pub allocation_generation: u64,
    pub binding_revision: u64,
    pub host_incarnation: String,
    pub lease_tag: String,
    pub outcome: ConnectorCommandAckOutcome,
    pub admission_fenced: Option<bool>,
    pub activity_generation: Option<u64>,
    pub pending_count: Option<u32>,
    pub active_count: Option<u32>,
}

impl ConnectorCommandAck {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.protocol_version != CONNECTOR_COMMAND_FENCE_PROTOCOL_V1 {
            return Err(RouteContractError::IncompatibleVersion);
        }
        if self.command_epoch == 0 || self.allocation_generation == 0 || self.binding_revision == 0
        {
            return Err(RouteContractError::InvalidV1Shape(
                "Connector ACK epoch, generation and binding revision must be positive.",
            ));
        }
        validate_token_id(&self.allocation_id)?;
        validate_token_id(&self.host_incarnation)?;
        validate_lease_tag(&self.lease_tag)?;

        match self.action {
            ConnectorCommandAction::Run
            | ConnectorCommandAction::Keep
            | ConnectorCommandAction::Resume => {
                if !matches!(
                    self.outcome,
                    ConnectorCommandAckOutcome::Ready
                        | ConnectorCommandAckOutcome::Starting
                        | ConnectorCommandAckOutcome::Unavailable
                ) {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Run/Keep/Resume ACK outcome must be ready, starting or unavailable.",
                    ));
                }
                if self.admission_fenced.is_some()
                    || self.activity_generation.is_some()
                    || self.pending_count.is_some()
                    || self.active_count.is_some()
                {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Drain activity fields are only allowed on Drain ACKs.",
                    ));
                }
            }
            ConnectorCommandAction::Drain => {
                let (Some(fenced), Some(_act_gen), Some(pending), Some(active)) = (
                    self.admission_fenced,
                    self.activity_generation,
                    self.pending_count,
                    self.active_count,
                ) else {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Drain ACK requires fenced, act_gen, pending and active fields.",
                    ));
                };
                if !fenced {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Drain ACK requires admission_fenced=true before activity sampling.",
                    ));
                }
                match self.outcome {
                    ConnectorCommandAckOutcome::DrainedZero => {
                        if pending != 0 || active != 0 {
                            return Err(RouteContractError::InvalidV1Shape(
                                "drained_zero ACK requires pending=0 and active=0.",
                            ));
                        }
                    }
                    ConnectorCommandAckOutcome::AbortedActive => {
                        if pending == 0 && active == 0 {
                            return Err(RouteContractError::InvalidV1Shape(
                                "aborted_active ACK requires positive pending or active work.",
                            ));
                        }
                    }
                    _ => {
                        return Err(RouteContractError::InvalidV1Shape(
                            "Drain ACK outcome must be drained_zero or aborted_active.",
                        ));
                    }
                }
            }
            ConnectorCommandAction::Stop => {
                if self.outcome != ConnectorCommandAckOutcome::Stopped {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Stop ACK outcome must be stopped.",
                    ));
                }
                if self.admission_fenced.is_some()
                    || self.activity_generation.is_some()
                    || self.pending_count.is_some()
                    || self.active_count.is_some()
                {
                    return Err(RouteContractError::InvalidV1Shape(
                        "Stop ACK must not include drain activity fields.",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Check whether this ACK matches the exact identity and epoch of `command`.
    pub fn matches_command(&self, command: &ConnectorCommand) -> bool {
        self.protocol_version == command.protocol_version
            && self.action == command.action
            && self.command_epoch == command.command_epoch
            && self.allocation_id == command.allocation_id
            && self.allocation_generation == command.allocation_generation
            && self.binding_revision == command.binding_revision
            && self.host_incarnation == command.host_incarnation
            && self.lease_tag == command.lease_tag
    }
}

/// Host -> Server running connector state carried in [`HEADER_ROUTE_CONNECTOR_STATE`]
/// to enable secret-free `Keep` on matching running incarnation/generation/revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorRuntimeState {
    pub protocol_version: u32,
    pub allocation_id: String,
    pub allocation_generation: u64,
    pub binding_revision: u64,
    pub host_incarnation: String,
    pub has_credential: bool,
    pub health: ConnectorReportedHealth,
}

impl ConnectorRuntimeState {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.protocol_version != CONNECTOR_COMMAND_FENCE_PROTOCOL_V1 {
            return Err(RouteContractError::IncompatibleVersion);
        }
        if self.allocation_generation == 0 || self.binding_revision == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "Connector runtime state generation and binding revision must be positive.",
            ));
        }
        validate_token_id(&self.allocation_id)?;
        validate_token_id(&self.host_incarnation)?;
        Ok(())
    }

    /// Returns `true` when this running connector state satisfies a secret-free
    /// `Keep` for the exact `(incarnation, allocation_id, allocation_generation, binding_revision)`.
    pub fn qualifies_for_keep(
        &self,
        host_incarnation: &str,
        allocation_id: &str,
        allocation_generation: u64,
        binding_revision: u64,
    ) -> bool {
        self.has_credential
            && matches!(
                self.health,
                ConnectorReportedHealth::Ready | ConnectorReportedHealth::Starting
            )
            && self.host_incarnation == host_incarnation
            && self.allocation_id == allocation_id
            && self.allocation_generation == allocation_generation
            && self.binding_revision == binding_revision
    }
}

/// Optional request-side command-fence headers attached to `POST /v1/connections/route-state`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteStateRequestFenceHeaders {
    pub protocol_version: Option<u32>,
    pub command_ack: Option<ConnectorCommandAck>,
    pub connector_state: Option<ConnectorRuntimeState>,
}

/// Optional response-side command-fence headers returned from `POST /v1/connections/route-state`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteStateResponseFenceHeaders {
    pub protocol_version: Option<u32>,
    pub command: Option<ConnectorCommand>,
}

impl RouteStateResponseFenceHeaders {
    pub fn v1(command: Option<ConnectorCommand>) -> Self {
        Self {
            protocol_version: Some(CONNECTOR_COMMAND_FENCE_PROTOCOL_V1),
            command,
        }
    }
}

pub(super) fn validate_token_id(value: &str) -> Result<(), RouteContractError> {
    if value.is_empty() || value.len() > MAX_COMMAND_FENCE_ID_BYTES {
        return Err(RouteContractError::InvalidV1Shape(
            "Command fence identifier is empty or exceeds maximum length.",
        ));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(RouteContractError::InvalidV1Shape(
            "Command fence identifier contains disallowed characters.",
        ));
    }
    Ok(())
}

pub(super) fn validate_lease_tag(value: &str) -> Result<(), RouteContractError> {
    if value.len() != LEASE_TAG_HEX_LEN
        || !value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(RouteContractError::InvalidV1Shape(
            "Command fence lease tag must be 16 lowercase hex characters.",
        ));
    }
    Ok(())
}
