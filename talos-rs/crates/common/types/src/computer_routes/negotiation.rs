use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    RouteContractError, COMPUTER_ROUTES_PROTOCOL_V1, LAN_DIRECT_PROTOCOL_V1, MAX_PROTOCOL_VERSIONS,
    NATIVE_CONTROL_PROTOCOL_V1,
};

/// Deployment-wide public forwarding provider. Native and Cloudflare are mutually exclusive.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum PublicForwarderKind {
    Native,
    Cloudflare,
}

/// Transport path kind for a Computer route.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum RouteKind {
    Native,
    Direct,
    Tunnel,
}

/// Readiness state of a Computer's configured public route.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum RouteReadiness {
    Wakeable,
    Starting,
    Ready,
    Draining,
    Unavailable,
}

impl RouteReadiness {
    /// Only `Ready` results may expose a usable endpoint descriptor.
    pub const fn exposes_descriptor(self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// Readiness clients with a closed v1 enum must opt into additional wire variants.
pub const HEADER_SESSION_READS: &str = "x-talos-session-reads";
pub const SESSION_READS_VERSION: &str = "2";

/// Closed operation allowlist for restricted Direct and Tunnel ingress.
#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum RouteOperation {
    SessionHistoryRead,
    SessionEventsSubscribe,
    SessionTimelineRecoveryRead,
    SessionDetailRead,
    SessionActiveTurnRead,
    SessionQueueRead,
    /// A single signed operation under the authenticated computer owner.
    ComputerRequest,
}

impl RouteOperation {
    pub const SUPPORTED: [Self; 7] = [
        Self::SessionHistoryRead,
        Self::SessionEventsSubscribe,
        Self::SessionTimelineRecoveryRead,
        Self::SessionDetailRead,
        Self::SessionActiveTurnRead,
        Self::SessionQueueRead,
        Self::ComputerRequest,
    ];
    pub const SESSION_READS: [Self; 6] = [
        Self::SessionHistoryRead,
        Self::SessionEventsSubscribe,
        Self::SessionTimelineRecoveryRead,
        Self::SessionDetailRead,
        Self::SessionActiveTurnRead,
        Self::SessionQueueRead,
    ];
}

/// Optional `computerRoutes` extension advertised inside `GET /v1/capabilities`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ComputerRouteCapabilities {
    pub versions: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub lan_direct_versions: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub native_control_versions: Vec<u32>,
}

impl ComputerRouteCapabilities {
    /// Validate capability invariants against the deployment's `relay` flag.
    pub fn validate(&self, relay: bool) -> Result<PublicForwarderKind, RouteContractError> {
        validate_version_list(&self.versions, false)?;
        validate_version_list(&self.lan_direct_versions, true)?;
        validate_version_list(&self.native_control_versions, true)?;

        if !relay && !self.native_control_versions.is_empty() {
            return Err(RouteContractError::ConflictingMode(
                "nativeControlVersions must be omitted when relay is false (Tunnel mode).",
            ));
        }

        Ok(if relay {
            PublicForwarderKind::Native
        } else {
            PublicForwarderKind::Cloudflare
        })
    }
}

/// Deployment-wide public route configuration validated at Connections startup.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct DeploymentRouteConfig {
    pub public_forwarder: PublicForwarderKind,
    pub relay_advertised: bool,
    pub lan_direct_enabled: bool,
    pub native_control_enabled: bool,
}

impl DeploymentRouteConfig {
    pub fn validate(&self) -> Result<(), RouteContractError> {
        match self.public_forwarder {
            PublicForwarderKind::Native if !self.relay_advertised => {
                Err(RouteContractError::ConflictingMode(
                    "Native public forwarder requires relay_advertised = true.",
                ))
            }
            PublicForwarderKind::Cloudflare if self.relay_advertised => {
                Err(RouteContractError::ConflictingMode(
                    "Cloudflare public forwarder requires relay_advertised = false.",
                ))
            }
            PublicForwarderKind::Cloudflare if self.native_control_enabled => {
                Err(RouteContractError::ConflictingMode(
                    "Cloudflare public forwarder cannot enable Native control framing.",
                ))
            }
            _ => Ok(()),
        }
    }

    pub fn to_capabilities(&self) -> Result<ComputerRouteCapabilities, RouteContractError> {
        self.validate()?;
        Ok(ComputerRouteCapabilities {
            versions: vec![COMPUTER_ROUTES_PROTOCOL_V1],
            lan_direct_versions: self
                .lan_direct_enabled
                .then_some(LAN_DIRECT_PROTOCOL_V1)
                .into_iter()
                .collect(),
            native_control_versions: self
                .native_control_enabled
                .then_some(NATIVE_CONTROL_PROTOCOL_V1)
                .into_iter()
                .collect(),
        })
    }
}

/// Client-side policy inputs for capability negotiation.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ClientNegotiationPolicy {
    pub supported_versions: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_lan_direct_versions: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_native_control_versions: Vec<u32>,
    pub allow_legacy_native: bool,
    pub allow_standalone: bool,
}

impl ClientNegotiationPolicy {
    pub fn v1_remote(lan_direct: bool, native_control: bool) -> Self {
        Self {
            supported_versions: vec![COMPUTER_ROUTES_PROTOCOL_V1],
            supported_lan_direct_versions: lan_direct
                .then_some(LAN_DIRECT_PROTOCOL_V1)
                .into_iter()
                .collect(),
            supported_native_control_versions: native_control
                .then_some(NATIVE_CONTROL_PROTOCOL_V1)
                .into_iter()
                .collect(),
            allow_legacy_native: true,
            allow_standalone: false,
        }
    }
}

/// Verified outcome of `GET /v1/capabilities` negotiation.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub enum NegotiatedRouteMode {
    RouteAware {
        protocol_version: u32,
        public_forwarder: PublicForwarderKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        lan_direct_version: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        native_control_version: Option<u32>,
    },
    LegacyNative,
    Standalone,
}

/// Negotiate the client's transport mode from `relay` and optional `computerRoutes`.
pub fn negotiate_computer_routes(
    relay: bool,
    advertised: Option<&ComputerRouteCapabilities>,
    policy: &ClientNegotiationPolicy,
) -> Result<NegotiatedRouteMode, RouteContractError> {
    match advertised {
        Some(caps) => {
            let public_forwarder = caps.validate(relay)?;
            let protocol_version =
                highest_common_version(&caps.versions, &policy.supported_versions)
                    .ok_or(RouteContractError::IncompatibleVersion)?;
            let lan_direct_version = highest_common_version(
                &caps.lan_direct_versions,
                &policy.supported_lan_direct_versions,
            );
            let native_control_version = match public_forwarder {
                PublicForwarderKind::Native => highest_common_version(
                    &caps.native_control_versions,
                    &policy.supported_native_control_versions,
                ),
                PublicForwarderKind::Cloudflare => None,
            };
            Ok(NegotiatedRouteMode::RouteAware {
                protocol_version,
                public_forwarder,
                lan_direct_version,
                native_control_version,
            })
        }
        None if relay => {
            if policy.allow_legacy_native {
                Ok(NegotiatedRouteMode::LegacyNative)
            } else {
                Err(RouteContractError::LegacyClientRejected)
            }
        }
        None => {
            if policy.allow_standalone {
                Ok(NegotiatedRouteMode::Standalone)
            } else {
                Err(RouteContractError::StandaloneNotAllowed)
            }
        }
    }
}

fn validate_version_list(versions: &[u32], allow_empty: bool) -> Result<(), RouteContractError> {
    if !allow_empty && versions.is_empty() {
        return Err(RouteContractError::InvalidV1Shape(
            "Protocol version list must not be empty.",
        ));
    }
    if versions.len() > MAX_PROTOCOL_VERSIONS {
        return Err(RouteContractError::InvalidV1Shape(
            "Protocol version list exceeds maximum v1 length.",
        ));
    }
    let mut seen = BTreeSet::new();
    for &version in versions {
        if version == 0 {
            return Err(RouteContractError::InvalidV1Shape(
                "Protocol version 0 is invalid.",
            ));
        }
        if !seen.insert(version) {
            return Err(RouteContractError::InvalidV1Shape(
                "Protocol version list must not contain duplicate entries.",
            ));
        }
    }
    Ok(())
}

fn highest_common_version(advertised: &[u32], supported: &[u32]) -> Option<u32> {
    advertised
        .iter()
        .copied()
        .filter(|version| supported.contains(version))
        .max()
}
