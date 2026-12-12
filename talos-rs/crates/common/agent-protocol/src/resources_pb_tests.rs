use super::*;
use talos_types::{ModelRef, ModelSelection, ReasoningEffort};

#[test]
fn spawn_model_survives_the_worker_boundary_and_omission_preserves_inheritance() {
    let selection = ModelSelection::new(
        ModelRef {
            provider: "custom".into(),
            id: "review".into(),
        },
        Some(ReasoningEffort::High),
    );
    let params = pb::SpawnSubagentParams {
        caller: Some(pb::AgentCaller {
            session_id: "root".into(),
            turn_id: "turn".into(),
            agent_id: "default".into(),
        }),
        task_name: "review".into(),
        prompt: "Review this change".into(),
        model_selection: Some(harness_pb::encode_model_selection(selection.clone())),
    };
    assert_eq!(
        decode_spawn_params(Some(params.clone()))
            .unwrap()
            .model_selection,
        Some(selection)
    );
    assert!(decode_spawn_params(Some(pb::SpawnSubagentParams {
        model_selection: None,
        ..params.clone()
    }))
    .unwrap()
    .model_selection
    .is_none());
    assert!(decode_spawn_params(Some(pb::SpawnSubagentParams {
        model_selection: Some(Default::default()),
        ..params
    }))
    .is_err());
}
