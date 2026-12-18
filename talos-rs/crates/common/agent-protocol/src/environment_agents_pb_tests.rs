use crate::generated_pb_codecs as gen;
use crate::{AgentDefinitionListResult, AgentDefinitionObservation};
use talos_types::{AgentDefinitionInfo, AgentProviderKind};
#[test]
fn legacy_kernel_definitions_remain_available_in_worker_replies_and_snapshots() {
    let definition = AgentDefinitionInfo {
        conversation_session_id: None,
        agent_id: "reviewer".into(),
        name: "Code reviewer".into(),
        enabled: true,
        description: "Reviews code".into(),
        provider_kind: AgentProviderKind::Kernel,
        provider_available: true,
        definition_revision: 42,
        system: false,
    };
    let mut wire = gen::encode_agent_definition_info_infallible(definition.clone());
    wire.provider_available = None;
    assert_eq!(gen::decode_agent_definition_info(wire).unwrap(), definition);

    let inventory = AgentDefinitionListResult {
        data: vec![AgentDefinitionObservation::from(&definition)],
    };
    let mut wire = gen::encode_agent_definitions_infallible(inventory.clone());
    wire.data[0].provider_available = None;
    assert_eq!(gen::decode_agent_definitions(wire).unwrap(), inventory);

    let snapshot = serde_json::to_value(&definition).unwrap();
    assert!(snapshot.get("providerAvailable").is_none());
    assert_eq!(
        serde_json::from_value::<AgentDefinitionInfo>(snapshot).unwrap(),
        definition
    );
}
#[test]
fn definition_and_inventory_preserve_worker_availability_independently_of_enabled() {
    for provider_available in [true, false] {
        let definition = AgentDefinitionInfo {
            agent_id: "reviewer".into(),
            conversation_session_id: Some("session-1".into()),
            name: "Code reviewer".into(),
            description: "Reviews code".into(),
            enabled: true,
            provider_kind: AgentProviderKind::Codex,
            provider_available,
            definition_revision: 42,
            system: false,
        };
        assert_eq!(
            gen::decode_agent_definition_info(gen::encode_agent_definition_info_infallible(
                definition.clone()
            ))
            .unwrap(),
            definition
        );
        let result = AgentDefinitionListResult {
            data: vec![AgentDefinitionObservation::from(&definition)],
        };
        assert_eq!(
            gen::decode_agent_definitions(gen::encode_agent_definitions_infallible(result.clone()))
                .unwrap(),
            result
        );
    }
}
#[test]
fn unknown_provider_is_rejected_at_the_transport_boundary() {
    assert!(
        gen::decode_agent_provider_kind(99, crate::environment_pb::invalid)
            .unwrap_err()
            .is_code(talos_error::ErrorCode::InvalidRequest)
    );
}

#[test]
fn provider_reason_is_optional_across_worker_and_json_boundaries() {
    use talos_types::{AgentProviderAvailability, AgentProviderUnavailableReason};
    for unavailable_reason in [None, Some(AgentProviderUnavailableReason::MissingCli)] {
        let item = AgentProviderAvailability {
            provider_kind: AgentProviderKind::Codex,
            available: false,
            unavailable_reason,
        };
        let wire = gen::encode_agent_provider_availability_infallible(item.clone());
        assert_eq!(gen::decode_agent_provider_availability(wire).unwrap(), item);
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(
            json.get("unavailableReason").is_some(),
            unavailable_reason.is_some()
        );
        assert_eq!(
            serde_json::from_value::<AgentProviderAvailability>(json).unwrap(),
            item
        );
    }
}
