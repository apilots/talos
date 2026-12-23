//! JSON-over-HTTPS Computer connection lifecycle protocol for Talos Connections.
//! Credentials and lease tokens never implement `Debug` and must never be logged.

use serde::{Deserialize, Serialize};

use crate::{NodeHealth, NodeSystemInfo};

pub const PATH_CONNECTION_REGISTER: &str = "/v1/connections/register";
pub const PATH_CONNECTION_VERIFY: &str = "/v1/connections/verify";
pub const PATH_CONNECTION_RENEW_LEASE: &str = "/v1/connections/renew-lease";
pub const PATH_CONNECTION_HEARTBEAT: &str = "/v1/connections/heartbeat";
pub const PATH_CONNECTION_UNREGISTER: &str = "/v1/connections/unregister";
pub const HEADER_CONNECTION_NODE_ID: &str = "x-talos-node-id";

/// Authenticated Computer credential or active lease pair.
/// Intentionally omits `Debug` so tokens cannot leak into logs or traces.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionAuth {
    pub node_id: String,
    pub token: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionRegisterRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_info: Option<NodeSystemInfo>,
}

/// Active lease issued on registration or renewal.
/// Intentionally omits `Debug` because `lease_token` is a secret.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionLeaseResponse {
    pub node_id: String,
    pub owner_user_id: String,
    pub lease_token: String,
    pub lease_expires_at: i64,
    pub heartbeat_interval_secs: u64,
    pub renew_before_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionHeartbeatRequest {
    pub health: NodeHealth,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionHeartbeatResponse {
    pub lease_expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionVerifyResponse {
    pub valid: bool,
    pub node_id: String,
    pub owner_user_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionUnregisterResponse {
    pub unregistered: bool,
}
