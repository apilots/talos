//! Lossless node-domain projections at the protobuf boundary.

pub use crate::generated_pb_codecs::{
    decode_node_create_request_infallible as decode_create, decode_node_created as decode_created,
    decode_node_credential as decode_credential, decode_node_get_request_infallible as decode_get,
    decode_node_lease_validity as decode_validity,
    decode_node_list_request_infallible as decode_list,
    decode_node_registration as decode_registration,
    decode_node_rotate_request_infallible as decode_rotate,
    decode_node_update_request as decode_update, encode_node_created_infallible as encode_created,
    encode_node_credential_infallible as encode_credential, encode_node_health as encode_health,
    encode_node_info_infallible as encode_info,
    encode_node_lease_validity_infallible as encode_validity,
    encode_node_register_params_infallible as encode_register,
    encode_node_registration_infallible as encode_registration,
    encode_node_status as encode_status,
};

use std::collections::HashSet;

use agent_pb as pb;
use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::generated_pb_codecs as gen;
use crate::{
    CreatedNode, Deployment, HeartbeatParams, LeaseValidity, NodeAuth, NodeCredential, NodeHealth,
    NodePage, NodeStatus, RegisterParams, Registration,
};

pub fn decode_auth(auth: Option<pb::NodeAuth>) -> TalosResult<NodeAuth> {
    let auth = auth.ok_or_else(invalid_request)?;
    if auth.node_id.trim().is_empty() || auth.token.is_empty() {
        return Err(invalid_request());
    }
    Ok(NodeAuth {
        node_id: auth.node_id,
        token: auth.token,
    })
}

pub fn encode_auth(auth: NodeAuth) -> pb::NodeAuth {
    pb::NodeAuth {
        node_id: auth.node_id,
        token: auth.token,
    }
}

pub fn decode_register(params: Option<pb::RegisterParams>) -> TalosResult<RegisterParams> {
    gen::decode_node_register_params(params.ok_or_else(invalid_request)?)
}

pub(crate) fn validate_register(params: &RegisterParams) -> TalosResult<()> {
    validate_deployments(&params.deployments)
}

fn validate_deployments(deployments: &[Deployment]) -> TalosResult<()> {
    let mut ids = HashSet::with_capacity(deployments.len());
    for deployment in deployments {
        if deployment.agent_id.trim().is_empty() || !ids.insert(&deployment.agent_id) {
            return Err(invalid_request());
        }
    }
    Ok(())
}

pub fn decode_deployments(entries: Vec<pb::Deployment>) -> TalosResult<Vec<Deployment>> {
    validate_deployments(&entries)?;
    Ok(entries)
}

pub fn decode_health(value: i32) -> TalosResult<NodeHealth> {
    gen::decode_node_health(value, invalid_request)
}

pub fn decode_status(value: i32) -> TalosResult<NodeStatus> {
    gen::decode_node_status(value, invalid_request)
}

pub(crate) fn validate_registration(value: &Registration) -> TalosResult<()> {
    if value.lease_token.is_empty() || value.owner_user_id.is_empty() {
        return Err(invalid_response());
    }
    Ok(())
}

pub(crate) fn validate_validity(value: &LeaseValidity) -> TalosResult<()> {
    if value.expires_at <= value.server_at {
        return Err(invalid_response());
    }
    Ok(())
}

pub fn decode_heartbeat_params(
    params: Option<pb::HeartbeatParams>,
) -> TalosResult<HeartbeatParams> {
    Ok(HeartbeatParams {
        health: decode_health(params.ok_or_else(invalid_request)?.health)?,
    })
}

pub fn encode_page(page: NodePage) -> pb::NodePage {
    pb::NodePage {
        data: page.data.into_iter().map(encode_info).collect(),
        next_cursor: page.next_cursor,
    }
}

pub fn require_empty(params: Option<pb::Empty>) -> TalosResult<()> {
    params.map(|_| ()).ok_or_else(invalid_request)
}

pub(crate) fn invalid_request() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, "Agent node request is malformed")
}

pub(crate) fn invalid_response() -> TalosError {
    TalosError::internal("Agent node response is malformed")
}

/// Decode the canonical public node object; unknown business enum values fail explicitly.
pub use crate::generated_pb_codecs::decode_node_info as decode_info;

pub(crate) fn validate_credential(value: &NodeCredential) -> TalosResult<()> {
    if value.node_id.is_empty() || value.token.is_empty() || value.expires_at <= 0 {
        return Err(invalid_response());
    }
    Ok(())
}

pub(crate) fn validate_created(value: &CreatedNode) -> TalosResult<()> {
    if value.node.node_id != value.credential.node_id {
        return Err(invalid_response());
    }
    Ok(())
}

#[cfg(test)]
#[path = "node_pb_tests.rs"]
mod tests;
