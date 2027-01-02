use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    require_non_empty, validate_https_origin, validate_operations, PublicForwarderKind,
    RouteContractError, RouteKind, RouteOperation, RouteReadiness, LAN_DIRECT_PROTOCOL_V1,
    MAX_DEMAND_RESERVATION_SECS, MAX_READINESS_COMPUTER_IDS, MAX_ROUTE_DESCRIPTOR_CACHE_SECS,
};

/// Lease, incarnation, authority epoch and revision binding shared across
/// grants, redemptions, route state and authorization sync.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AuthorityBinding {
    pub computer_id: String,
    pub host_incarnation: String,
    pub authority_epoch: String,
    #[ts(type = "number")]
    pub deployment_revision: u64,
    #[ts(type = "number")]
    pub binding_revision: u64,
}

impl AuthorityBinding {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(&self.computer_id, "binding.computerId must not be empty.")?;
        require_non_empty(
            &self.host_incarnation,
            "binding.hostIncarnation must not be empty.",
        )?;
        require_non_empty(
            &self.authority_epoch,
            "binding.authorityEpoch must not be empty.",
        )?;
        if self.deployment_revision == 0 || self.binding_revision == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "binding revisions must be greater than zero.",
            ));
        }
        Ok(())
    }
}

/// Resolved route candidate descriptor for Native, Direct or Tunnel paths.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteEndpointDescriptor {
    pub route_id: String,
    pub kind: RouteKind,
    #[ts(type = "number")]
    pub revision: u64,
    pub host_incarnation: String,
    pub capabilities: Vec<RouteOperation>,
    #[ts(type = "number")]
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub host_key_ref: Option<String>,
}

impl RouteEndpointDescriptor {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(&self.route_id, "descriptor.routeId must not be empty.")?;
        require_non_empty(
            &self.host_incarnation,
            "descriptor.hostIncarnation must not be empty.",
        )?;
        if self.revision == 0 || self.expires_at <= 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "descriptor revision and expiresAt must be positive.",
            ));
        }
        validate_operations(&self.capabilities)?;

        match self.kind {
            RouteKind::Native => {
                if self.origin.is_some() || self.host_key_ref.is_some() {
                    return Err(RouteContractError::ConflictingMode(
                        "Native route descriptor must not carry an alternate origin or hostKeyRef.",
                    ));
                }
            }
            RouteKind::Direct | RouteKind::Tunnel => {
                let origin = self
                    .origin
                    .as_deref()
                    .ok_or(RouteContractError::InvalidV1Shape(
                        "Alternate descriptor requires origin.",
                    ))?;
                validate_https_origin(origin, self.kind)?;
                let key_ref =
                    self.host_key_ref
                        .as_deref()
                        .ok_or(RouteContractError::InvalidV1Shape(
                            "Alternate descriptor requires hostKeyRef.",
                        ))?;
                require_non_empty(key_ref, "descriptor.hostKeyRef must not be empty.")?;
            }
        }
        Ok(())
    }
}

/// Configured public forwarder readiness and optional ready descriptor.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct PublicRouteState {
    pub provider: PublicForwarderKind,
    pub readiness: RouteReadiness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub descriptor: Option<RouteEndpointDescriptor>,
}

impl PublicRouteState {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        match (&self.descriptor, self.readiness.exposes_descriptor()) {
            (Some(_), false) => Err(RouteContractError::InvalidV1Shape(
                "Only Ready public route states may expose a descriptor.",
            )),
            (Some(descriptor), true) => {
                descriptor.validate()?;
                match (self.provider, descriptor.kind) {
                    (PublicForwarderKind::Native, RouteKind::Native)
                    | (PublicForwarderKind::Cloudflare, RouteKind::Tunnel) => Ok(()),
                    _ => Err(RouteContractError::ConflictingMode(
                        "Public route descriptor kind conflicts with configured provider.",
                    )),
                }
            }
            (None, _) => Ok(()),
        }
    }
}

/// Policy filtering input evaluated before exposing readiness, descriptors,
/// demand handles or alternate-route grants.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RoutePolicyFilterInput {
    pub issuer: String,
    pub account_id: String,
    pub actor_id: String,
    pub device_key_id: String,
    pub computer_id: String,
    pub requested_operations: Vec<RouteOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub client_lan_direct_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub target_session_id: Option<String>,
}

impl RoutePolicyFilterInput {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(&self.issuer, "policy.issuer must not be empty.")?;
        require_non_empty(&self.account_id, "policy.accountId must not be empty.")?;
        require_non_empty(&self.actor_id, "policy.actorId must not be empty.")?;
        require_non_empty(&self.device_key_id, "policy.deviceKeyId must not be empty.")?;
        require_non_empty(&self.computer_id, "policy.computerId must not be empty.")?;
        validate_operations(&self.requested_operations)?;
        if let Some(version) = self.client_lan_direct_version {
            if version != LAN_DIRECT_PROTOCOL_V1 {
                return Err(RouteContractError::IncompatibleVersion);
            }
        }
        if let Some(session_id) = &self.target_session_id {
            require_non_empty(session_id, "policy.targetSessionId must not be empty.")?;
        }
        Ok(())
    }
}

/// Request for `POST /v1/connections/route-readiness`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteReadinessRequest {
    pub computer_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub lan_direct_version: Option<u32>,
}

impl RouteReadinessRequest {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.computer_ids.is_empty() || self.computer_ids.len() > MAX_READINESS_COMPUTER_IDS {
            return Err(RouteContractError::InvalidV1Shape(
                "readiness.computerIds must contain between 1 and 256 entries.",
            ));
        }
        let mut seen = BTreeSet::new();
        for id in &self.computer_ids {
            require_non_empty(id, "readiness.computerIds entries must not be empty.")?;
            if !seen.insert(id.as_str()) {
                return Err(RouteContractError::InvalidV1Shape(
                    "readiness.computerIds must not contain duplicate entries.",
                ));
            }
        }
        if let Some(version) = self.lan_direct_version {
            if version != LAN_DIRECT_PROTOCOL_V1 {
                return Err(RouteContractError::IncompatibleVersion);
            }
        }
        Ok(())
    }
}

/// Policy-filtered capability summary for one authorized Computer.
/// Never carries private addresses or unknown Computers.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ComputerRouteReadinessSummary {
    pub computer_id: String,
    pub public_forwarder: PublicForwarderKind,
    pub public_readiness: RouteReadiness,
    pub direct_available: bool,
    pub supported_operations: Vec<RouteOperation>,
}

impl ComputerRouteReadinessSummary {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(
            &self.computer_id,
            "readinessSummary.computerId must not be empty.",
        )?;
        let mut seen = BTreeSet::new();
        for &op in &self.supported_operations {
            if !seen.insert(op) {
                return Err(RouteContractError::InvalidV1Shape(
                    "readinessSummary.supportedOperations must not contain duplicates.",
                ));
            }
        }
        Ok(())
    }
}

/// Response for `POST /v1/connections/route-readiness`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteReadinessResponse {
    pub items: Vec<ComputerRouteReadinessSummary>,
}

impl RouteReadinessResponse {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        if self.items.len() > MAX_READINESS_COMPUTER_IDS {
            return Err(RouteContractError::InvalidV1Shape(
                "readiness response items exceed maximum page size.",
            ));
        }
        let mut seen = BTreeSet::new();
        for item in &self.items {
            item.validate()?;
            if !seen.insert(item.computer_id.as_str()) {
                return Err(RouteContractError::InvalidV1Shape(
                    "readiness response contains duplicate computerId entries.",
                ));
            }
        }
        Ok(())
    }
}

/// Request for `POST /v1/computers/{id}/resolve`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ResolveComputerRouteRequest {
    pub target_session_id: String,
    pub operations: Vec<RouteOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub lan_direct_version: Option<u32>,
    pub device_key_id: String,
}

impl ResolveComputerRouteRequest {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(
            &self.target_session_id,
            "resolve.targetSessionId must not be empty.",
        )?;
        require_non_empty(
            &self.device_key_id,
            "resolve.deviceKeyId must not be empty.",
        )?;
        super::validate_product_scope(&self.target_session_id, &self.operations)?;
        if let Some(version) = self.lan_direct_version {
            if version != LAN_DIRECT_PROTOCOL_V1 {
                return Err(RouteContractError::IncompatibleVersion);
            }
        }
        Ok(())
    }
}

/// Response for `POST /v1/computers/{id}/resolve`.
/// Exposes `authorityEpoch` and `deploymentRevision` required by subsequent
/// alternate-route grant requests.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ResolveComputerRouteResponse {
    pub computer_id: String,
    pub authority_epoch: String,
    #[ts(type = "number")]
    pub deployment_revision: u64,
    pub public_forwarder: PublicRouteState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub direct: Option<RouteEndpointDescriptor>,
    #[ts(type = "number")]
    pub resolved_at: i64,
    #[ts(type = "number")]
    pub expires_at: i64,
}

impl ResolveComputerRouteResponse {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(&self.computer_id, "resolve.computerId must not be empty.")?;
        require_non_empty(
            &self.authority_epoch,
            "resolve.authorityEpoch must not be empty.",
        )?;
        if self.deployment_revision == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "resolve.deploymentRevision must be greater than zero.",
            ));
        }
        self.public_forwarder.validate()?;
        if let Some(direct) = &self.direct {
            if direct.kind != RouteKind::Direct {
                return Err(RouteContractError::ConflictingMode(
                    "resolve.direct descriptor must have kind = direct.",
                ));
            }
            direct.validate()?;
        }
        if self.resolved_at <= 0 || self.expires_at <= self.resolved_at {
            return Err(RouteContractError::InvalidV1Shape(
                "resolve.expiresAt must be greater than resolvedAt.",
            ));
        }
        if self.expires_at - self.resolved_at > MAX_ROUTE_DESCRIPTOR_CACHE_SECS {
            return Err(RouteContractError::InvalidV1Shape(
                "resolve descriptor TTL exceeds the v1 30-second bound.",
            ));
        }
        Ok(())
    }
}

/// Request for `POST /v1/computers/{id}/demand`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AcquireRouteDemandRequest {
    pub client_request_id: String,
    pub device_key_id: String,
    pub target_session_id: String,
    pub operations: Vec<RouteOperation>,
}

impl AcquireRouteDemandRequest {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        require_non_empty(
            &self.client_request_id,
            "demand.clientRequestId must not be empty.",
        )?;
        require_non_empty(&self.device_key_id, "demand.deviceKeyId must not be empty.")?;
        require_non_empty(
            &self.target_session_id,
            "demand.targetSessionId must not be empty.",
        )?;
        super::validate_product_scope(&self.target_session_id, &self.operations)?;
        Ok(())
    }
}

/// Response for `POST /v1/computers/{id}/demand`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AcquireRouteDemandResponse {
    pub demand_id: String,
    pub computer_id: String,
    pub readiness: RouteReadiness,
    #[ts(type = "number")]
    pub expires_at: i64,
    #[ts(type = "number")]
    pub retry_after_ms: u64,
}

impl AcquireRouteDemandResponse {
    pub fn validate(&self, now_secs: i64) -> Result<(), RouteContractError> {
        require_non_empty(&self.demand_id, "demand.demandId must not be empty.")?;
        require_non_empty(&self.computer_id, "demand.computerId must not be empty.")?;
        if self.expires_at <= now_secs || self.expires_at - now_secs > MAX_DEMAND_RESERVATION_SECS {
            return Err(RouteContractError::InvalidV1Shape(
                "demand.expiresAt violates the v1 60-second reservation bound.",
            ));
        }
        Ok(())
    }
}

/// Response for `DELETE /v1/computers/{id}/demand/{demandId}`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ReleaseRouteDemandResponse {
    pub demand_id: String,
    pub released: bool,
}
