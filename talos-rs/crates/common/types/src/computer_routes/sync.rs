use std::collections::BTreeSet;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    require_non_empty, validate_https_origin, validate_operations, PublicForwarderKind,
    RouteContractError, RouteFailureKind, RouteKind, RouteOperation, RouteReadiness,
    COMPUTER_ROUTES_PROTOCOL_V1, MAX_ROUTE_BINDING_ACTIVITIES, MAX_SYNC_COVERED_DECISIONS,
    MAX_SYNC_UPDATES,
};

/// Host-published LAN Direct endpoint advertisement inside `route-state`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct DirectEndpointPublication {
    pub route_id: String,
    pub origin: String,
    pub host_key_ref: String,
    #[ts(type = "number")]
    pub listener_revision: u64,
    pub capabilities: Vec<RouteOperation>,
    #[ts(type = "number")]
    pub expires_at: i64,
}

impl DirectEndpointPublication {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(&self.route_id, "direct.routeId must not be empty.")?;
        validate_https_origin(&self.origin, RouteKind::Direct)?;
        require_non_empty(&self.host_key_ref, "direct.hostKeyRef must not be empty.")?;
        if self.listener_revision == 0 || self.expires_at <= 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "direct listenerRevision and expiresAt must be positive.",
            ));
        }
        validate_operations(&self.capabilities)?;
        Ok(())
    }
}

/// Per-binding pending and active work counters reported by the Host.
/// Only Tunnel-bound work retains Tunnel allocation capacity.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteBindingActivity {
    pub route_id: String,
    pub kind: RouteKind,
    #[ts(type = "number")]
    pub binding_revision: u64,
    #[ts(type = "number")]
    pub activity_generation: u64,
    pub pending_count: u32,
    pub active_count: u32,
}

impl RouteBindingActivity {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.kind == RouteKind::Native {
            return Err(RouteContractError::ConflictingMode(
                "Activity reports require a Direct or Tunnel binding.",
            ));
        }
        require_non_empty(&self.route_id, "activity.routeId must not be empty.")?;
        if self.binding_revision == 0 || self.activity_generation == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "activity bindingRevision and activityGeneration must be positive.",
            ));
        }
        Ok(())
    }
}

/// Request for `POST /v1/connections/route-state`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct HostRouteStateRequest {
    pub host_incarnation: String,
    pub host_verification_key: String,
    pub host_key_ref: String,
    pub recovery_capable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub direct_endpoint: Option<DirectEndpointPublication>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub reported_public_readiness: Option<RouteReadiness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub acknowledged_desired_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activities: Vec<RouteBindingActivity>,
}

impl HostRouteStateRequest {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(
            &self.host_incarnation,
            "routeState.hostIncarnation must not be empty.",
        )?;
        require_non_empty(
            &self.host_verification_key,
            "routeState.hostVerificationKey must not be empty.",
        )?;
        require_non_empty(
            &self.host_key_ref,
            "routeState.hostKeyRef must not be empty.",
        )?;
        if let Some(direct) = &self.direct_endpoint {
            direct.validate()?;
        }
        if self.activities.len() > MAX_ROUTE_BINDING_ACTIVITIES {
            return Err(RouteContractError::InvalidV1Shape(
                "routeState.activities exceeds maximum v1 length.",
            ));
        }
        for activity in &self.activities {
            activity.validate()?;
        }
        Ok(())
    }
}

/// Desired public connector state returned to the Host by `route-state`.
#[derive(Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub enum DesiredConnectorState {
    None,
    Tunnel {
        allocation_id: String,
        #[ts(type = "number")]
        allocation_generation: u64,
        #[ts(type = "number")]
        binding_revision: u64,
        origin: String,
        connector_token: String,
    },
    Drain {
        allocation_id: String,
        #[ts(type = "number")]
        allocation_generation: u64,
        #[ts(type = "number")]
        binding_revision: u64,
    },
}

impl fmt::Debug for DesiredConnectorState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Tunnel {
                allocation_id,
                allocation_generation,
                binding_revision,
                origin,
                connector_token: _,
            } => f
                .debug_struct("Tunnel")
                .field("allocation_id", allocation_id)
                .field("allocation_generation", allocation_generation)
                .field("binding_revision", binding_revision)
                .field("origin", origin)
                .field("connector_token", &"[REDACTED]")
                .finish(),
            Self::Drain {
                allocation_id,
                allocation_generation,
                binding_revision,
            } => f
                .debug_struct("Drain")
                .field("allocation_id", allocation_id)
                .field("allocation_generation", allocation_generation)
                .field("binding_revision", binding_revision)
                .finish(),
        }
    }
}

/// Response for `POST /v1/connections/route-state`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct HostRouteStateResponse {
    pub authority_epoch: String,
    #[ts(type = "number")]
    pub deployment_revision: u64,
    #[ts(type = "number")]
    pub desired_revision: u64,
    pub public_forwarder: PublicForwarderKind,
    pub desired_connector: DesiredConnectorState,
    #[ts(type = "number")]
    pub lease_expires_at: i64,
}

impl HostRouteStateResponse {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(
            &self.authority_epoch,
            "routeState.authorityEpoch must not be empty.",
        )?;
        if self.deployment_revision == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "routeState.deploymentRevision must be greater than zero.",
            ));
        }
        match (self.public_forwarder, &self.desired_connector) {
            (PublicForwarderKind::Native, DesiredConnectorState::None)
            | (PublicForwarderKind::Cloudflare, DesiredConnectorState::None) => Ok(()),
            (PublicForwarderKind::Native, _) => Err(RouteContractError::ConflictingMode(
                "Native deployment cannot assign a Tunnel or Drain connector state.",
            )),
            (
                PublicForwarderKind::Cloudflare,
                DesiredConnectorState::Tunnel {
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                    origin,
                    connector_token,
                },
            ) => {
                require_non_empty(
                    allocation_id,
                    "desiredConnector.allocationId must not be empty.",
                )?;
                require_non_empty(
                    connector_token,
                    "desiredConnector.connectorToken must not be empty.",
                )?;
                if *allocation_generation == 0 || *binding_revision == 0 {
                    return Err(RouteContractError::InvalidV1Shape(
                        "desiredConnector generation and bindingRevision must be positive.",
                    ));
                }
                validate_https_origin(origin, RouteKind::Tunnel)
            }
            (
                PublicForwarderKind::Cloudflare,
                DesiredConnectorState::Drain {
                    allocation_id,
                    allocation_generation,
                    binding_revision,
                },
            ) => {
                require_non_empty(
                    allocation_id,
                    "desiredConnector.allocationId must not be empty.",
                )?;
                if *allocation_generation == 0 || *binding_revision == 0 {
                    return Err(RouteContractError::InvalidV1Shape(
                        "desiredConnector generation and bindingRevision must be positive.",
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Exact pending or active decision reference covered by an authorization sync.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AuthorizationDecisionRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub pending_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub decision_id: Option<String>,
    pub route_id: String,
    pub route_kind: RouteKind,
    #[ts(type = "number")]
    pub binding_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub required_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub required_sequence: Option<u64>,
}

impl AuthorizationDecisionRef {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.route_kind == RouteKind::Native {
            return Err(RouteContractError::ConflictingMode(
                "Authorization sync covers Direct and Tunnel decisions only.",
            ));
        }
        if let Some(pending_id) = &self.pending_id {
            require_non_empty(pending_id, "decisionRef.pendingId must not be empty.")?;
        }
        if let Some(decision_id) = &self.decision_id {
            require_non_empty(decision_id, "decisionRef.decisionId must not be empty.")?;
        }
        if self.pending_id.is_none() && self.decision_id.is_none() {
            return Err(RouteContractError::InvalidV1Shape(
                "AuthorizationDecisionRef requires pendingId or decisionId.",
            ));
        }
        require_non_empty(&self.route_id, "decisionRef.routeId must not be empty.")?;
        if self.binding_revision == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "decisionRef.bindingRevision must be greater than zero.",
            ));
        }
        if self.required_generation == Some(0) || self.required_sequence == Some(0) {
            return Err(RouteContractError::InvalidV1Shape(
                "decisionRef requiredGeneration and requiredSequence must be positive when set.",
            ));
        }
        Ok(())
    }
}

/// Request for `POST /v1/connections/authorization-sync`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AuthorizationSyncRequest {
    pub sync_request_id: String,
    pub host_incarnation: String,
    pub authority_epoch: String,
    #[ts(type = "number")]
    pub last_applied_sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub snapshot_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub page_cursor: Option<String>,
    pub covered_decisions: Vec<AuthorizationDecisionRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activities: Vec<RouteBindingActivity>,
}

impl AuthorizationSyncRequest {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(
            &self.sync_request_id,
            "sync.syncRequestId must not be empty.",
        )?;
        require_non_empty(
            &self.host_incarnation,
            "sync.hostIncarnation must not be empty.",
        )?;
        require_non_empty(
            &self.authority_epoch,
            "sync.authorityEpoch must not be empty.",
        )?;
        if let Some(snapshot_id) = &self.snapshot_id {
            require_non_empty(snapshot_id, "sync.snapshotId must not be empty.")?;
        }
        if self.snapshot_revision == Some(0) {
            return Err(RouteContractError::InvalidV1Shape(
                "sync.snapshotRevision must be positive when set.",
            ));
        }
        if self.covered_decisions.len() > MAX_SYNC_COVERED_DECISIONS {
            return Err(RouteContractError::InvalidV1Shape(
                "sync.coveredDecisions exceeds maximum v1 length.",
            ));
        }
        for decision in &self.covered_decisions {
            decision.validate()?;
        }
        if self.activities.len() > MAX_ROUTE_BINDING_ACTIVITIES {
            return Err(RouteContractError::InvalidV1Shape(
                "sync.activities exceeds maximum v1 length.",
            ));
        }
        for activity in &self.activities {
            activity.validate()?;
        }
        Ok(())
    }
}

/// Restrictive control update payload. Push messages can only restrict access
/// or request an authenticated pull; they never grant access or extend freshness.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub enum ControlUpdatePayload {
    InvalidateAuthorizationGeneration {
        account_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        device_key_id: Option<String>,
        #[ts(type = "number")]
        min_valid_generation: u64,
    },
    RetireBindingRevision {
        route_id: String,
        route_kind: RouteKind,
        #[ts(type = "number")]
        retired_revision: u64,
    },
    RevokeDecision {
        decision_id: String,
    },
    RequestSync,
}

impl ControlUpdatePayload {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        match self {
            Self::InvalidateAuthorizationGeneration {
                account_id,
                device_key_id,
                min_valid_generation,
            } => {
                require_non_empty(account_id, "update.accountId must not be empty.")?;
                if let Some(dk) = device_key_id {
                    require_non_empty(dk, "update.deviceKeyId must not be empty.")?;
                }
                if *min_valid_generation == 0 {
                    return Err(RouteContractError::InvalidV1Shape(
                        "update.minValidGeneration must be greater than zero.",
                    ));
                }
                Ok(())
            }
            Self::RetireBindingRevision {
                route_id,
                route_kind,
                retired_revision,
            } => {
                if *route_kind == RouteKind::Native {
                    return Err(RouteContractError::ConflictingMode(
                        "RetireBindingRevision applies only to Direct or Tunnel routes.",
                    ));
                }
                require_non_empty(route_id, "update.routeId must not be empty.")?;
                if *retired_revision == 0 {
                    return Err(RouteContractError::InvalidV1Shape(
                        "update.retiredRevision must be greater than zero.",
                    ));
                }
                Ok(())
            }
            Self::RevokeDecision { decision_id } => {
                require_non_empty(decision_id, "update.decisionId must not be empty.")
            }
            Self::RequestSync => Ok(()),
        }
    }
}

/// Ordered control invalidation envelope shared across sync and managed callbacks.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct HostControlUpdate {
    pub protocol_version: u32,
    pub update_id: String,
    pub computer_id: String,
    pub host_incarnation: String,
    pub authority_epoch: String,
    #[ts(type = "number")]
    pub sequence: u64,
    pub payload: ControlUpdatePayload,
}

impl HostControlUpdate {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.protocol_version != COMPUTER_ROUTES_PROTOCOL_V1 {
            return Err(RouteContractError::IncompatibleVersion);
        }
        require_non_empty(&self.update_id, "update.updateId must not be empty.")?;
        require_non_empty(&self.computer_id, "update.computerId must not be empty.")?;
        require_non_empty(
            &self.host_incarnation,
            "update.hostIncarnation must not be empty.",
        )?;
        require_non_empty(
            &self.authority_epoch,
            "update.authorityEpoch must not be empty.",
        )?;
        if self.sequence == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "update.sequence must be greater than zero.",
            ));
        }
        self.payload.validate()
    }
}

/// Current validity evidence for a covered decision in a sync response.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub enum CoveredDecisionStatus {
    Valid {
        #[ts(type = "number")]
        current_generation: u64,
        #[ts(type = "number")]
        proof_expires_at: i64,
        #[ts(type = "number")]
        lease_expires_at: i64,
        #[ts(type = "number")]
        session_expires_at: i64,
    },
    Denied {
        reason: RouteFailureKind,
    },
    Unknown,
}

/// Decision coverage entry in `AuthorizationSyncResponse`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct CoveredDecisionOutcome {
    pub decision_id: String,
    #[ts(type = "number")]
    pub covered_sequence: u64,
    pub status: CoveredDecisionStatus,
}

impl CoveredDecisionOutcome {
    pub fn validate(&self, watermark_sequence: u64) -> Result<(), RouteContractError> {
        require_non_empty(&self.decision_id, "decision.decisionId must not be empty.")?;
        if self.covered_sequence == 0 || self.covered_sequence > watermark_sequence {
            return Err(RouteContractError::InvalidV1Shape(
                "decision.coveredSequence must be within 1..=watermarkSequence.",
            ));
        }
        match &self.status {
            CoveredDecisionStatus::Valid {
                current_generation,
                proof_expires_at,
                lease_expires_at,
                session_expires_at,
            } => {
                if *current_generation == 0
                    || *session_expires_at <= 0
                    || *session_expires_at > *proof_expires_at
                    || *session_expires_at > *lease_expires_at
                {
                    return Err(RouteContractError::InvalidV1Shape(
                        "covered Valid decision has invalid generation or deadline bounds.",
                    ));
                }
                Ok(())
            }
            CoveredDecisionStatus::Denied { reason } => {
                if reason.permits_public_fallback() {
                    return Err(RouteContractError::ConflictingMode(
                        "covered Denied decision cannot use a reachability or platform restriction reason.",
                    ));
                }
                Ok(())
            }
            CoveredDecisionStatus::Unknown => Ok(()),
        }
    }
}

/// Whether a sync response is incremental from `lastAppliedSequence` or a full
/// immutable snapshot after log truncation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum AuthorizationSyncMode {
    Incremental,
    FullSnapshot,
}

/// Response for `POST /v1/connections/authorization-sync`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AuthorizationSyncResponse {
    pub sync_request_id: String,
    pub authority_epoch: String,
    pub host_incarnation: String,
    pub mode: AuthorizationSyncMode,
    #[ts(type = "number")]
    pub watermark_sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub snapshot_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub next_cursor: Option<String>,
    pub updates: Vec<HostControlUpdate>,
    pub decisions: Vec<CoveredDecisionOutcome>,
    #[ts(type = "number")]
    pub lease_expires_at: i64,
    #[ts(type = "number")]
    pub server_time_at: i64,
}

impl AuthorizationSyncResponse {
    /// Verify response epoch, incarnation, request binding, snapshot metadata
    /// and update sequence monotonicity against the originating sync request.
    pub fn validate_against(
        &self,
        request: &AuthorizationSyncRequest,
    ) -> Result<(), RouteContractError> {
        if self.sync_request_id != request.sync_request_id {
            return Err(RouteContractError::InvalidV1Shape(
                "sync response syncRequestId does not match request.",
            ));
        }
        if self.authority_epoch != request.authority_epoch
            || self.host_incarnation != request.host_incarnation
        {
            return Err(RouteContractError::ConflictingMode(
                "sync response epoch or hostIncarnation does not match request.",
            ));
        }
        if self.mode == AuthorizationSyncMode::Incremental
            && self.watermark_sequence < request.last_applied_sequence
        {
            return Err(RouteContractError::InvalidV1Shape(
                "incremental sync watermark regressed below lastAppliedSequence.",
            ));
        }
        if self.mode == AuthorizationSyncMode::FullSnapshot {
            let Some(snapshot_id) = self.snapshot_id.as_deref() else {
                return Err(RouteContractError::InvalidV1Shape(
                    "fullSnapshot sync response requires snapshotId.",
                ));
            };
            require_non_empty(snapshot_id, "sync.snapshotId must not be empty.")?;
            if self.snapshot_revision.unwrap_or(0) == 0 {
                return Err(RouteContractError::InvalidV1Shape(
                    "fullSnapshot sync response requires positive snapshotRevision.",
                ));
            }
        }

        if self.updates.len() > MAX_SYNC_UPDATES {
            return Err(RouteContractError::InvalidV1Shape(
                "sync response updates exceed maximum v1 length.",
            ));
        }
        if self.decisions.len() > MAX_SYNC_COVERED_DECISIONS {
            return Err(RouteContractError::InvalidV1Shape(
                "sync response decisions exceed maximum v1 length.",
            ));
        }
        if self.lease_expires_at <= 0 || self.server_time_at <= 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "sync response timestamps must be positive.",
            ));
        }

        let mut previous_sequence = 0u64;
        for update in &self.updates {
            update.validate()?;
            if update.authority_epoch != self.authority_epoch
                || update.host_incarnation != self.host_incarnation
            {
                return Err(RouteContractError::ConflictingMode(
                    "sync update epoch or hostIncarnation does not match response.",
                ));
            }
            if update.sequence <= previous_sequence || update.sequence > self.watermark_sequence {
                return Err(RouteContractError::InvalidV1Shape(
                    "sync updates must be strictly ordered within watermarkSequence.",
                ));
            }
            previous_sequence = update.sequence;
        }
        let mut seen_decisions = BTreeSet::new();
        for decision in &self.decisions {
            decision.validate(self.watermark_sequence)?;
            if !seen_decisions.insert(decision.decision_id.as_str()) {
                return Err(RouteContractError::InvalidV1Shape(
                    "sync response contains duplicate decisionId entries.",
                ));
            }
        }
        Ok(())
    }
}
