//! Lossless node-domain projections at the protobuf boundary.

use std::collections::HashSet;

use agent_pb as pb;
use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::{
    CreateNodeRequest, CreatedNode, Deployment, GetNodeRequest, HeartbeatParams, HeartbeatResult,
    LeaseValidity, ListNodesRequest, NodeAuth, NodeCredential, NodeHealth, NodeInfo, NodeMode,
    NodePage, NodeStatus, RegisterParams, Registration, RotateCredentialRequest, UpdateNodeRequest,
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
    let params = params.ok_or_else(invalid_request)?;
    Ok(RegisterParams {
        node_type: decode_node_type(params.r#type.as_deref(), params.product_owner)?,
        deployments: decode_deployments(params.deployments)?,
        system_info: params.system_info.map(decode_system_info).transpose()?,
    })
}

pub fn decode_deployments(entries: Vec<pb::Deployment>) -> TalosResult<Vec<Deployment>> {
    let mut deployments = Vec::with_capacity(entries.len());
    let mut ids = HashSet::new();
    for deployment in entries {
        if deployment.agent_id.trim().is_empty() || !ids.insert(deployment.agent_id.clone()) {
            return Err(invalid_request());
        }
        deployments.push(Deployment {
            agent_id: deployment.agent_id,
        });
    }
    Ok(deployments)
}

pub fn encode_register(params: RegisterParams) -> pb::RegisterParams {
    pb::RegisterParams {
        product_owner: match params.node_type {
            talos_types::NodeType::Personal => pb::NodeProductOwner::Computer as i32,
            talos_types::NodeType::Managed => pb::NodeProductOwner::Server as i32,
        },
        r#type: Some(params.node_type.as_str().into()),
        system_info: params.system_info.map(encode_system_info),
        deployments: params
            .deployments
            .into_iter()
            .map(|deployment| pb::Deployment {
                agent_id: deployment.agent_id,
            })
            .collect(),
    }
}

fn decode_node_type(value: Option<&str>, legacy: i32) -> TalosResult<talos_types::NodeType> {
    use talos_types::NodeType;

    let legacy = match pb::NodeProductOwner::try_from(legacy) {
        Ok(pb::NodeProductOwner::Computer) => Some(NodeType::Personal),
        Ok(pb::NodeProductOwner::Server) => Some(NodeType::Managed),
        Ok(pb::NodeProductOwner::Unspecified) => None,
        Err(_) => return Err(invalid_request()),
    };
    let Some(value) = value else {
        return legacy.ok_or_else(invalid_request);
    };
    let node_type = NodeType::try_from(value).map_err(|()| invalid_request())?;
    if legacy.is_some_and(|legacy| legacy != node_type) {
        return Err(invalid_request());
    }
    Ok(node_type)
}

pub fn decode_health(value: i32) -> TalosResult<NodeHealth> {
    match pb::NodeHealth::try_from(value) {
        Ok(pb::NodeHealth::Unknown) => Ok(NodeHealth::Unknown),
        Ok(pb::NodeHealth::Healthy) => Ok(NodeHealth::Healthy),
        Ok(pb::NodeHealth::Degraded) => Ok(NodeHealth::Degraded),
        Ok(pb::NodeHealth::Unspecified) | Err(_) => Err(invalid_request()),
    }
}

pub fn encode_health(health: NodeHealth) -> i32 {
    match health {
        NodeHealth::Unknown => pb::NodeHealth::Unknown as i32,
        NodeHealth::Healthy => pb::NodeHealth::Healthy as i32,
        NodeHealth::Degraded => pb::NodeHealth::Degraded as i32,
    }
}

pub fn decode_status(value: i32) -> TalosResult<NodeStatus> {
    match pb::NodeStatus::try_from(value) {
        Ok(pb::NodeStatus::Enabled) => Ok(NodeStatus::Enabled),
        Ok(pb::NodeStatus::Disabled) => Ok(NodeStatus::Disabled),
        Ok(pb::NodeStatus::Unspecified) | Err(_) => Err(invalid_request()),
    }
}

pub fn encode_status(status: NodeStatus) -> i32 {
    match status {
        NodeStatus::Enabled => pb::NodeStatus::Enabled as i32,
        NodeStatus::Disabled => pb::NodeStatus::Disabled as i32,
    }
}

pub fn encode_registration(registration: Registration) -> pb::Registration {
    pb::Registration {
        lease_token: registration.lease_token,
        validity: Some(encode_validity(registration.validity)),
        owner_user_id: registration.owner_user_id,
    }
}

pub fn decode_registration(value: pb::Registration) -> TalosResult<Registration> {
    if value.lease_token.is_empty() || value.owner_user_id.is_empty() {
        return Err(invalid_response());
    }
    Ok(Registration {
        lease_token: value.lease_token,
        validity: decode_validity(value.validity.ok_or_else(invalid_response)?)?,
        owner_user_id: value.owner_user_id,
    })
}

pub fn encode_validity(validity: LeaseValidity) -> pb::LeaseValidity {
    pb::LeaseValidity {
        expires_at: validity.expires_at,
        server_at: validity.server_at,
    }
}

pub fn decode_validity(value: pb::LeaseValidity) -> TalosResult<LeaseValidity> {
    if value.expires_at <= value.server_at {
        return Err(invalid_response());
    }
    Ok(LeaseValidity {
        expires_at: value.expires_at,
        server_at: value.server_at,
    })
}

pub fn encode_heartbeat(result: HeartbeatResult) -> pb::HeartbeatResult {
    pb::HeartbeatResult {
        received_at: result.received_at,
        registration_required: result.registration_required,
    }
}

pub fn decode_heartbeat(value: pb::HeartbeatResult) -> HeartbeatResult {
    HeartbeatResult {
        received_at: value.received_at,
        registration_required: value.registration_required,
    }
}

pub fn decode_heartbeat_params(
    params: Option<pb::HeartbeatParams>,
) -> TalosResult<HeartbeatParams> {
    Ok(HeartbeatParams {
        health: decode_health(params.ok_or_else(invalid_request)?.health)?,
    })
}

pub fn encode_info(info: NodeInfo) -> pb::NodeInfo {
    pb::NodeInfo {
        system_info: info.system_info.map(encode_system_info),
        node_id: info.node_id,
        display_name: info.display_name,
        mode: match info.mode {
            NodeMode::Embedded => pb::NodeMode::Embedded as i32,
            NodeMode::Remote => pb::NodeMode::Remote as i32,
        },
        endpoint: info.endpoint,
        status: encode_status(info.status),
        health: encode_health(info.health),
        lease_expires_at: info.lease_expires_at,
        last_heartbeat_at: info.last_heartbeat_at,
        created_at: info.created_at,
        updated_at: info.updated_at,
        owner_user_id: info.owner_user_id,
        available: info.available,
        credential_expires_at: info.credential_expires_at,
        managed_worker_phase: info.managed_worker_phase.map(encode_managed_phase),
    }
}

pub fn encode_credential(credential: NodeCredential) -> pb::NodeCredential {
    pb::NodeCredential {
        node_id: credential.node_id,
        token: credential.token,
        expires_at: credential.expires_at,
    }
}

pub fn encode_created(created: CreatedNode) -> pb::CreatedNode {
    pb::CreatedNode {
        node: Some(encode_info(created.node)),
        credential: Some(encode_credential(created.credential)),
    }
}

pub fn encode_page(page: NodePage) -> pb::NodePage {
    pb::NodePage {
        data: page.data.into_iter().map(encode_info).collect(),
        next_cursor: page.next_cursor,
    }
}

pub fn decode_create(value: pb::CreateNodeRequest) -> CreateNodeRequest {
    CreateNodeRequest {
        display_name: value.display_name,
        endpoint: value.endpoint,
        owner_user_id: value.owner_user_id,
        credential_expires_at: value.credential_expires_at,
    }
}

pub fn decode_get(value: pb::GetNodeRequest) -> GetNodeRequest {
    GetNodeRequest {
        node_id: value.node_id,
    }
}

pub fn decode_list(value: pb::ListNodesRequest) -> ListNodesRequest {
    ListNodesRequest {
        cursor: value.cursor,
        limit: value.limit,
    }
}

pub fn decode_update(value: pb::UpdateNodeRequest) -> TalosResult<UpdateNodeRequest> {
    Ok(UpdateNodeRequest {
        node_id: value.node_id,
        display_name: value.display_name,
        endpoint: value.endpoint,
        status: decode_status(value.status)?,
    })
}

pub fn decode_rotate(value: pb::RotateCredentialRequest) -> RotateCredentialRequest {
    RotateCredentialRequest {
        node_id: value.node_id,
        expires_at: value.expires_at,
    }
}

pub fn require_empty(params: Option<pb::Empty>) -> TalosResult<()> {
    params.map(|_| ()).ok_or_else(invalid_request)
}

fn invalid_request() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, "Agent node request is malformed")
}

fn invalid_response() -> TalosError {
    TalosError::internal("Agent node response is malformed")
}

/// Decode the canonical public node object; unknown business enum values fail explicitly.
pub fn decode_info(value: pb::NodeInfo) -> TalosResult<NodeInfo> {
    let mode = match pb::NodeMode::try_from(value.mode).map_err(|_| invalid_response())? {
        pb::NodeMode::Embedded => NodeMode::Embedded,
        pb::NodeMode::Remote => NodeMode::Remote,
        pb::NodeMode::Unspecified => return Err(invalid_response()),
    };
    Ok(NodeInfo {
        managed_worker_phase: value
            .managed_worker_phase
            .map(decode_managed_phase)
            .transpose()?,
        system_info: value.system_info.map(decode_system_info).transpose()?,
        node_id: value.node_id,
        display_name: value.display_name,
        mode,
        endpoint: value.endpoint,
        status: decode_status(value.status)?,
        health: decode_health(value.health)?,
        lease_expires_at: value.lease_expires_at,
        last_heartbeat_at: value.last_heartbeat_at,
        created_at: value.created_at,
        updated_at: value.updated_at,
        owner_user_id: value.owner_user_id,
        available: value.available,
        credential_expires_at: value.credential_expires_at,
    })
}

pub fn decode_credential(value: pb::NodeCredential) -> TalosResult<NodeCredential> {
    if value.node_id.is_empty() || value.token.is_empty() || value.expires_at <= 0 {
        return Err(invalid_response());
    }
    Ok(NodeCredential {
        node_id: value.node_id,
        token: value.token,
        expires_at: value.expires_at,
    })
}

pub fn decode_created(value: pb::CreatedNode) -> TalosResult<CreatedNode> {
    let node = decode_info(value.node.ok_or_else(invalid_response)?)?;
    let credential = decode_credential(value.credential.ok_or_else(invalid_response)?)?;
    if node.node_id != credential.node_id {
        return Err(invalid_response());
    }
    Ok(CreatedNode { node, credential })
}

fn encode_system_info(value: talos_types::NodeSystemInfo) -> pb::NodeSystemInfo {
    pb::NodeSystemInfo {
        os: match value.os {
            talos_types::NodeOperatingSystem::Linux => pb::NodeOperatingSystem::Linux as i32,
            talos_types::NodeOperatingSystem::MacOs => pb::NodeOperatingSystem::MacOs as i32,
        },
        os_version: value.os_version,
        architecture: value.architecture,
        hostname: value.hostname,
        cpu_model: value.cpu_model,
        logical_cpu_count: value.logical_cpu_count,
        memory_bytes: value.memory_bytes,
        board_model: value.board_model,
        graphics: value.graphics,
        worker_version: value.worker_version,
        network_interfaces: value
            .network_interfaces
            .into_iter()
            .map(|n| pb::NodeNetworkInterface {
                name: n.name,
                mac_address: n.mac_address,
            })
            .collect(),
    }
}
fn decode_system_info(value: pb::NodeSystemInfo) -> TalosResult<talos_types::NodeSystemInfo> {
    Ok(talos_types::NodeSystemInfo {
        os: match pb::NodeOperatingSystem::try_from(value.os) {
            Ok(pb::NodeOperatingSystem::Linux) => talos_types::NodeOperatingSystem::Linux,
            Ok(pb::NodeOperatingSystem::MacOs) => talos_types::NodeOperatingSystem::MacOs,
            _ => return Err(invalid_request()),
        },
        os_version: value.os_version,
        architecture: value.architecture,
        hostname: value.hostname,
        cpu_model: value.cpu_model,
        logical_cpu_count: value.logical_cpu_count,
        memory_bytes: value.memory_bytes,
        board_model: value.board_model,
        graphics: value.graphics,
        worker_version: value.worker_version,
        network_interfaces: value
            .network_interfaces
            .into_iter()
            .map(|n| talos_types::NodeNetworkInterface {
                name: n.name,
                mac_address: n.mac_address,
            })
            .collect(),
    })
}

fn encode_managed_phase(value: talos_types::ManagedWorkerPhase) -> i32 {
    match value {
        talos_types::ManagedWorkerPhase::Provisioning => {
            pb::ManagedWorkerPhase::Provisioning as i32
        }
        talos_types::ManagedWorkerPhase::Starting => pb::ManagedWorkerPhase::Starting as i32,
        talos_types::ManagedWorkerPhase::WaitingForRegistration => {
            pb::ManagedWorkerPhase::WaitingForRegistration as i32
        }
        talos_types::ManagedWorkerPhase::Ready => pb::ManagedWorkerPhase::Ready as i32,
        talos_types::ManagedWorkerPhase::Sleeping => pb::ManagedWorkerPhase::Sleeping as i32,
        talos_types::ManagedWorkerPhase::Stopped => pb::ManagedWorkerPhase::Stopped as i32,
        talos_types::ManagedWorkerPhase::Offline => pb::ManagedWorkerPhase::Offline as i32,
        talos_types::ManagedWorkerPhase::Stopping => pb::ManagedWorkerPhase::Stopping as i32,
        talos_types::ManagedWorkerPhase::Resetting => pb::ManagedWorkerPhase::Resetting as i32,
        talos_types::ManagedWorkerPhase::Deleting => pb::ManagedWorkerPhase::Deleting as i32,
        talos_types::ManagedWorkerPhase::Failed => pb::ManagedWorkerPhase::Failed as i32,
    }
}
fn decode_managed_phase(value: i32) -> TalosResult<talos_types::ManagedWorkerPhase> {
    match pb::ManagedWorkerPhase::try_from(value).map_err(|_| invalid_response())? {
        pb::ManagedWorkerPhase::Provisioning => Ok(talos_types::ManagedWorkerPhase::Provisioning),
        pb::ManagedWorkerPhase::Starting => Ok(talos_types::ManagedWorkerPhase::Starting),
        pb::ManagedWorkerPhase::WaitingForRegistration => {
            Ok(talos_types::ManagedWorkerPhase::WaitingForRegistration)
        }
        pb::ManagedWorkerPhase::Ready => Ok(talos_types::ManagedWorkerPhase::Ready),
        pb::ManagedWorkerPhase::Sleeping => Ok(talos_types::ManagedWorkerPhase::Sleeping),
        pb::ManagedWorkerPhase::Stopped => Ok(talos_types::ManagedWorkerPhase::Stopped),
        pb::ManagedWorkerPhase::Offline => Ok(talos_types::ManagedWorkerPhase::Offline),
        pb::ManagedWorkerPhase::Stopping => Ok(talos_types::ManagedWorkerPhase::Stopping),
        pb::ManagedWorkerPhase::Resetting => Ok(talos_types::ManagedWorkerPhase::Resetting),
        pb::ManagedWorkerPhase::Deleting => Ok(talos_types::ManagedWorkerPhase::Deleting),
        pb::ManagedWorkerPhase::Failed => Ok(talos_types::ManagedWorkerPhase::Failed),
        pb::ManagedWorkerPhase::Unspecified => Err(invalid_response()),
    }
}

#[cfg(test)]
#[path = "node_pb_tests.rs"]
mod tests;
