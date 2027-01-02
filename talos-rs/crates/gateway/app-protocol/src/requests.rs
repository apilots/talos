use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use ts_rs::TS;

use crate::errors::AppServerErrorBody;
use crate::version::ProtocolVersion;
use talos_types::FileUploadRequest;
#[cfg(test)]
use talos_types::*;

#[path = "client_method.rs"]
mod client_method;
pub use client_method::ClientMethod;

macro_rules! is_null_default {
    (null) => {
        true
    };
    (opt_obj) => {
        false
    };
    (obj) => {
        false
    };
}

macro_rules! define_client_requests {
    ($(
        (
            $variant:ident,
            $wire:literal,
            $fn:ident,
            $req:ty,
            $resp:ty,
            [ $(#[$attr:meta])* ],
            $param_def:ident,
            $transfer:ident,
            $target:ident
        );
    )*) => {
        #[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
        #[serde(tag = "method", content = "params", rename_all = "snake_case")]
        pub enum ClientRequestParams {
            $(
                #[serde(rename = $wire)]
                $variant($(#[$attr])* $req),
            )*
        }

        impl ClientRequest {
            pub fn decode(
                method: &str,
                params: Option<serde_json::Value>,
            ) -> Result<Self, AppServerErrorBody> {
                let method_kind = ClientMethod::from_str(method)?;
                let default_null = match method_kind {
                    $(ClientMethod::$variant => is_null_default!($param_def),)*
                };
                let params_value = params.unwrap_or_else(|| {
                    if default_null {
                        serde_json::Value::Null
                    } else {
                        serde_json::Value::Object(Default::default())
                    }
                });
                let params = match method_kind {
                    $(ClientMethod::$variant => ClientRequestParams::$variant(decode(params_value)?),)*
                };
                Ok(Self {
                    computer_id: None,
                    method: method_kind,
                    params,
                })
            }
        }

        impl ClientRequestParams {
            /// Preserve the single typed method contract across product transports.
            pub fn method(&self) -> ClientMethod {
                match self {
                    $(Self::$variant(..) => ClientMethod::$variant,)*
                }
            }
        }
    };
}

gateway_api_manifest!(define_client_requests);

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ArtifactPublishParams {
    pub request: talos_types::ArtifactPublishRequest,
    pub data_base64: String,
}

/// App Server upload envelope; other file methods use shared request objects directly.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct FileUploadParams {
    pub request: FileUploadRequest,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClientRequest {
    pub computer_id: Option<String>,
    pub method: ClientMethod,
    pub params: ClientRequestParams,
}

fn decode<T: for<'de> Deserialize<'de>>(value: serde_json::Value) -> Result<T, AppServerErrorBody> {
    serde_json::from_value(value)
        .map_err(|error| AppServerErrorBody::invalid_params(error.to_string()))
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct InitializeParams {
    pub client_info: ClientInfo,
    pub capabilities: ClientCapabilities,
    #[serde(default)]
    pub actor_credentials: Option<ActorCredentials>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct InitializeResponse {
    pub protocol_version: ProtocolVersion,
    pub server_info: ServerInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ClientInfo {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    pub version: String,
    pub kind: ClientKind,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ClientKind {
    Desktop,
    Cli,
    Sdk,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub auth_enabled: bool,
    pub cloud_auth_url: Option<String>,
    pub capabilities: ServerCapabilities,
}

/// Optional modules assembled by this product host, independent of account settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
    pub relay: bool,
    #[serde(default)]
    pub session_artifacts: bool,
    #[serde(default)]
    pub swarm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub computer_routes: Option<talos_types::ComputerRouteCapabilities>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ClientCapabilities {
    pub protocol_version: ProtocolVersion,
    pub supports_server_requests: bool,
    pub supports_event_replay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ActorCredentials {
    pub credential: ActorCredential,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActorCredential {
    ExistingSessionToken { token: String },
}

#[cfg(test)]
#[path = "requests_tests.rs"]
mod tests;

#[path = "request_routing.rs"]
mod routing;
