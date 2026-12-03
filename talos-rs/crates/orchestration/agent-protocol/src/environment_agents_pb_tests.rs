use super::*;
#[test]
fn complete_definition_round_trip_preserves_setup_and_revision() {
    let definition = AgentDefinitionInfo {
        conversation_session_id: None,
        agent_id: "reviewer".into(),
        name: "Code reviewer".into(),
        enabled: true,
        description: "Reviews code".into(),
        instructions: "Check correctness".into(),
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
fn create_round_trip_preserves_exact_identity_and_provider() {
    let request = AgentDefinitionCreateParams {
        agent_id: "stable-id".into(),
        name: "Reviewer".into(),
        enabled: false,
        description: "Review".into(),
        instructions: "Instructions".into(),
        provider_kind: AgentProviderKind::Kernel,
    };
    assert_eq!(
        decode_create_agent_definition_params(Some(
            encode_create_agent_definition_params(request.clone()).unwrap()
        ))
        .unwrap(),
        request
    );
}
#[test]
fn unknown_provider_is_rejected_at_the_transport_boundary() {
    assert!(decode_agent_provider(99)
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
}
