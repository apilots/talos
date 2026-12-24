//! Safe Desktop host APIs. Node credentials never cross this boundary.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct DesktopComputerIdentityResponse {
    /// Static metadata collected by the local Computer at startup, independent of Server connectivity.
    pub system_info: crate::NodeSystemInfo,
    pub node_id: Option<String>,
    pub connections_endpoint: Option<String>,
    #[schemars(
        description = "Public PEM roots for this Connections service, when custom trust is configured."
    )]
    #[ts(optional = nullable)]
    pub connections_trusted_ca_pem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct DesktopComputerEnrollParams {
    /// Explicit UUID for credential recovery. Omitted/null enrolls or reuses saved identity.
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
}
