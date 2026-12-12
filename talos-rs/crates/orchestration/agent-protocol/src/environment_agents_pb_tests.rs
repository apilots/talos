use crate::generated_pb_codecs as gen;
use crate::{AgentDefinitionListResult, AgentDefinitionObservation};
use agent_pb as pb;
use talos_types::{AgentDefinitionInfo, AgentProviderKind};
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
        gen::decode_agent_definition_info(gen::encode_agent_definition_info_infallible(
            definition.clone()
        ))
        .unwrap(),
        definition
    );
}
#[test]
fn definition_list_round_trip_preserves_only_observation_fields() {
    let result = AgentDefinitionListResult {
        data: vec![AgentDefinitionObservation {
            agent_id: "reviewer".into(),
            conversation_session_id: Some("session-1".into()),
            name: "Code reviewer".into(),
            enabled: true,
            provider_kind: AgentProviderKind::Kernel,
            definition_revision: 42,
            system: false,
        }],
    };
    assert_eq!(
        gen::decode_agent_definitions(gen::encode_agent_definitions_infallible(result.clone()))
            .unwrap(),
        result
    );
}
#[test]
fn unknown_provider_is_rejected_at_the_transport_boundary() {
    assert!(gen::decode_agent_definition_info(pb::AgentDefinitionInfo {
        provider_kind: 99,
        ..Default::default()
    })
    .unwrap_err()
    .is_code(talos_error::ErrorCode::InvalidRequest));
}
