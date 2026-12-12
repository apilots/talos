use super::*;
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
    let mut wire = encode_agent_definition_info(definition.clone()).unwrap();
    wire.provider_available = None;
    assert_eq!(decode_agent_definition_info(wire).unwrap(), definition);

    let inventory = AgentDefinitionListResult {
        data: vec![AgentDefinitionObservation::from(&definition)],
    };
    let mut wire = encode_list_agent_definitions_result(inventory.clone()).unwrap();
    wire.data[0].provider_available = None;
    assert_eq!(
        decode_list_agent_definitions_result(wire).unwrap(),
        inventory
    );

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
            decode_agent_definition_info(encode_agent_definition_info(definition.clone()).unwrap())
                .unwrap(),
            definition
        );
        let result = AgentDefinitionListResult {
            data: vec![AgentDefinitionObservation::from(&definition)],
        };
        assert_eq!(
            decode_list_agent_definitions_result(
                encode_list_agent_definitions_result(result.clone()).unwrap()
            )
            .unwrap(),
            result
        );
    }
}
#[test]
fn unknown_provider_is_rejected_at_the_transport_boundary() {
    assert!(decode_agent_provider(99)
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
}
