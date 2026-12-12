use super::*;
#[test]
fn complete_definition_round_trip_preserves_setup_and_revision() {
    let definition = AgentDefinitionInfo {
        conversation_session_id: None,
        agent_id: "reviewer".into(),
        name: "Code reviewer".into(),
        enabled: true,
        description: "Reviews code".into(),
        provider_kind: AgentProviderKind::Kernel,
        definition_revision: 42,
        system: false,
    };
    assert_eq!(
        decode_agent_definition_info(encode_agent_definition_info(definition.clone()).unwrap())
            .unwrap(),
        definition
    );
}
#[test]
fn definition_list_round_trip_preserves_only_observation_fields() {
    for provider_available in [true, false] {
        let result = AgentDefinitionListResult {
            data: vec![AgentDefinitionObservation {
                agent_id: "reviewer".into(),
                conversation_session_id: Some("session-1".into()),
                name: "Code reviewer".into(),
                enabled: true,
                provider_kind: AgentProviderKind::Kernel,
                provider_available,
                definition_revision: 42,
                system: false,
            }],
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
