use super::*;

#[tokio::test]
async fn provider_memory_formation_skips_an_empty_session_without_calling_a_model() {
    let directory = tempfile::tempdir().unwrap();
    let provider = provider(directory.path());
    let result = talos_agent::AgentProvider::form_dream_memory(
        &provider,
        context(AgentTurnRef::new("memory", "maintenance"), directory.path()).session,
        |_| async { panic!("An empty Session must not call a model") },
    )
    .await
    .unwrap();
    assert_eq!(
        result,
        talos_agent::AgentMemoryFormationResult {
            covers_until_seq: None
        }
    );
}
