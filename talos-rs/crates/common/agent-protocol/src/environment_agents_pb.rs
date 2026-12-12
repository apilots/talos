//! Typed definition projections shared by direct and outbound Worker RPC.
use crate::environment_pb::invalid;
use crate::*;
use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::{AgentDefinitionInfo, AgentProviderKind};
pub fn encode_agent_provider(value: AgentProviderKind) -> i32 {
    match value {
        AgentProviderKind::Kernel => 1,
        AgentProviderKind::Codex => 2,
        AgentProviderKind::Antigravity => 3,
        AgentProviderKind::Pi => 4,
        AgentProviderKind::Claude => 5,
    }
}
pub fn decode_agent_provider(value: i32) -> TalosResult<AgentProviderKind> {
    match value {
        1 => Ok(AgentProviderKind::Kernel),
        2 => Ok(AgentProviderKind::Codex),
        3 => Ok(AgentProviderKind::Antigravity),
        4 => Ok(AgentProviderKind::Pi),
        5 => Ok(AgentProviderKind::Claude),
        _ => Err(invalid()),
    }
}
pub fn encode_agent_definition_info(
    value: AgentDefinitionInfo,
) -> TalosResult<pb::AgentDefinitionInfo> {
    Ok(definition_info_pb(value))
}
pub(crate) fn definition_info_pb(value: AgentDefinitionInfo) -> pb::AgentDefinitionInfo {
    pb::AgentDefinitionInfo {
        conversation_session_id: value.conversation_session_id,
        agent_id: value.agent_id,
        name: value.name,
        enabled: value.enabled,
        description: value.description,
        provider_kind: encode_agent_provider(value.provider_kind),
        provider_available: Some(value.provider_available),
        definition_revision: value.definition_revision,
        system: value.system,
    }
}
pub fn decode_agent_definition_info(
    value: pb::AgentDefinitionInfo,
) -> TalosResult<AgentDefinitionInfo> {
    let provider_kind = decode_agent_provider(value.provider_kind)?;
    Ok(AgentDefinitionInfo {
        conversation_session_id: value.conversation_session_id,
        agent_id: value.agent_id,
        name: value.name,
        enabled: value.enabled,
        description: value.description,
        provider_kind,
        provider_available: value
            .provider_available
            .unwrap_or(provider_kind == AgentProviderKind::Kernel),
        definition_revision: value.definition_revision,
        system: value.system,
    })
}
pub fn encode_list_agent_definitions_params(
    _value: AgentDefinitionListParams,
) -> TalosResult<pb::AgentDefinitionListParams> {
    Ok(pb::AgentDefinitionListParams {})
}
pub fn decode_list_agent_definitions_params(
    value: Option<pb::AgentDefinitionListParams>,
) -> TalosResult<AgentDefinitionListParams> {
    let _value = value.ok_or_else(invalid)?;
    Ok(AgentDefinitionListParams {})
}
pub fn encode_list_agent_definitions_result(
    value: AgentDefinitionListResult,
) -> TalosResult<pb::AgentDefinitions> {
    Ok(pb::AgentDefinitions {
        data: value
            .data
            .into_iter()
            .map(|value| pb::AgentDefinitionObservation {
                agent_id: value.agent_id,
                name: value.name,
                enabled: value.enabled,
                provider_kind: encode_agent_provider(value.provider_kind),
                provider_available: Some(value.provider_available),
                definition_revision: value.definition_revision,
                system: value.system,
                conversation_session_id: value.conversation_session_id,
            })
            .collect(),
    })
}
pub fn decode_list_agent_definitions_result(
    value: pb::AgentDefinitions,
) -> TalosResult<AgentDefinitionListResult> {
    Ok(AgentDefinitionListResult {
        data: value
            .data
            .into_iter()
            .map(|value| {
                let provider_kind = decode_agent_provider(value.provider_kind)?;
                Ok(AgentDefinitionObservation {
                    agent_id: value.agent_id,
                    name: value.name,
                    enabled: value.enabled,
                    provider_kind,
                    provider_available: value
                        .provider_available
                        .unwrap_or(provider_kind == AgentProviderKind::Kernel),
                    definition_revision: value.definition_revision,
                    system: value.system,
                    conversation_session_id: value.conversation_session_id,
                })
            })
            .collect::<TalosResult<_>>()?,
    })
}
pub fn encode_read_agent_definition_params(
    value: AgentDefinitionReadParams,
) -> TalosResult<pb::AgentDefinitionReadParams> {
    Ok(pb::AgentDefinitionReadParams {
        agent_id: value.agent_id,
    })
}
pub fn decode_read_agent_definition_params(
    value: Option<pb::AgentDefinitionReadParams>,
) -> TalosResult<AgentDefinitionReadParams> {
    let value = value.ok_or_else(invalid)?;
    Ok(AgentDefinitionReadParams {
        agent_id: value.agent_id,
    })
}
pub use decode_agent_definition_info as decode_read_agent_definition_result;
pub use encode_agent_definition_info as encode_read_agent_definition_result;
pub fn encode_create_agent_definition_params(
    value: AgentDefinitionCreateParams,
) -> TalosResult<pb::AgentDefinitionCreateParams> {
    Ok(pb::AgentDefinitionCreateParams {
        agent_id: value.agent_id,
        name: value.name,
        enabled: value.enabled,
        description: value.description,
        provider_kind: encode_agent_provider(value.provider_kind),
    })
}
pub fn decode_create_agent_definition_params(
    value: Option<pb::AgentDefinitionCreateParams>,
) -> TalosResult<AgentDefinitionCreateParams> {
    let value = value.ok_or_else(invalid)?;
    Ok(AgentDefinitionCreateParams {
        agent_id: value.agent_id,
        name: value.name,
        enabled: value.enabled,
        description: value.description,
        provider_kind: decode_agent_provider(value.provider_kind)?,
    })
}
pub use decode_agent_definition_info as decode_create_agent_definition_result;
pub use encode_agent_definition_info as encode_create_agent_definition_result;
pub fn encode_update_agent_definition_params(
    value: AgentDefinitionUpdateParams,
) -> TalosResult<pb::AgentDefinitionUpdateParams> {
    Ok(pb::AgentDefinitionUpdateParams {
        agent_id: value.agent_id,
        expected_definition_revision: value.expected_definition_revision,
        name: value.name,
        enabled: value.enabled,
        description: value.description,
    })
}
pub fn decode_update_agent_definition_params(
    value: Option<pb::AgentDefinitionUpdateParams>,
) -> TalosResult<AgentDefinitionUpdateParams> {
    let value = value.ok_or_else(invalid)?;
    Ok(AgentDefinitionUpdateParams {
        agent_id: value.agent_id,
        expected_definition_revision: value.expected_definition_revision,
        name: value.name,
        enabled: value.enabled,
        description: value.description,
    })
}
pub use decode_agent_definition_info as decode_update_agent_definition_result;
pub use encode_agent_definition_info as encode_update_agent_definition_result;
pub fn encode_delete_agent_definition_params(
    value: AgentDefinitionDeleteParams,
) -> TalosResult<pb::AgentDefinitionDeleteParams> {
    Ok(pb::AgentDefinitionDeleteParams {
        agent_id: value.agent_id,
        expected_definition_revision: value.expected_definition_revision,
    })
}
pub fn decode_delete_agent_definition_params(
    value: Option<pb::AgentDefinitionDeleteParams>,
) -> TalosResult<AgentDefinitionDeleteParams> {
    let value = value.ok_or_else(invalid)?;
    Ok(AgentDefinitionDeleteParams {
        agent_id: value.agent_id,
        expected_definition_revision: value.expected_definition_revision,
    })
}
pub fn encode_delete_agent_definition_result(_value: ()) -> TalosResult<pb::Empty> {
    Ok(pb::Empty {})
}
pub fn decode_delete_agent_definition_result(_value: pb::Empty) -> TalosResult<()> {
    Ok(())
}

#[cfg(test)]
#[path = "environment_agents_pb_tests.rs"]
mod tests;

pub fn encode_list_agent_providers_params(
    _: AgentProviderListParams,
) -> TalosResult<pb::AgentProviderListParams> {
    Ok(pb::AgentProviderListParams {})
}
pub fn decode_list_agent_providers_params(
    value: Option<pb::AgentProviderListParams>,
) -> TalosResult<AgentProviderListParams> {
    value.ok_or_else(invalid)?;
    Ok(AgentProviderListParams {})
}
pub fn encode_list_agent_providers_result(
    value: talos_types::AgentProviderListResponse,
) -> TalosResult<pb::AgentProviderList> {
    Ok(pb::AgentProviderList {
        data: value
            .data
            .into_iter()
            .map(|item| pb::AgentProviderAvailability {
                provider_kind: encode_agent_provider(item.provider_kind),
                available: item.available,
            })
            .collect(),
    })
}
pub fn decode_list_agent_providers_result(
    value: pb::AgentProviderList,
) -> TalosResult<talos_types::AgentProviderListResponse> {
    Ok(talos_types::AgentProviderListResponse {
        data: value
            .data
            .into_iter()
            .map(|item| {
                Ok(talos_types::AgentProviderAvailability {
                    provider_kind: decode_agent_provider(item.provider_kind)?,
                    available: item.available,
                })
            })
            .collect::<TalosResult<_>>()?,
    })
}
