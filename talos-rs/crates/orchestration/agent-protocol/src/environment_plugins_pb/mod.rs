//! Projections for Plugin and MCP RPC payloads.
use crate::{environment_pb::invalid, generated_pb_codecs as gen};
use agent_pb as pb;
use talos_error::TalosResult;

#[cfg(test)]
#[path = "projection_tests.rs"]
mod tests;

pub use crate::generated_pb_codecs::{
    decode_mcp_authentication_response, decode_mcp_definition_ref,
    encode_mcp_authentication_response,
    encode_mcp_authentication_start_request as encode_start_mcp_authentication_params,
    encode_mcp_definition_ref,
};

pub fn decode_start_mcp_authentication_params(
    value: Option<pb::McpAuthenticationStartParams>,
) -> TalosResult<talos_types::McpAuthenticationStartRequest> {
    gen::decode_mcp_authentication_start_request(value.ok_or_else(invalid)?)
}
