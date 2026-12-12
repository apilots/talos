use crate::generated_pb_codecs as gen;
use agent_pb as pb;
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
        model_selection: Some(pb::ModelSelection {
            provider: "custom".into(),
            model_id: "review".into(),
            agent_options: None,
            reasoning_effort: Some(pb::ReasoningEffort::High as i32),
        }),
    };
    let request = gen::decode_spawn_subagent_params(params.clone()).unwrap();
    assert_eq!(request.model_selection, Some(selection));
    assert_eq!(
        gen::encode_spawn_subagent_params_infallible(request),
        params
    );
    assert!(gen::decode_spawn_subagent_params(pb::SpawnSubagentParams {
        model_selection: None,
        ..params.clone()
    })
    .unwrap()
    .model_selection
    .is_none());
    assert!(gen::decode_spawn_subagent_params(pb::SpawnSubagentParams {
        model_selection: Some(Default::default()),
        ..params
    })
    .is_err());
}
