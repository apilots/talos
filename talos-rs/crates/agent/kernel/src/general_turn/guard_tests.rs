use super::super::tests::{stop_response, ScriptedProvider};
use super::*;
use std::sync::atomic::Ordering;
use talos_llm_provider::Role;

#[test]
fn forced_finalization_prompt_requires_visible_answer_without_tools() {
    assert!(FORCED_FINALIZATION_INSTRUCTION.contains("final-answer phase"));
    assert!(FORCED_FINALIZATION_INSTRUCTION.contains("assistant response body"));
    assert!(FORCED_FINALIZATION_INSTRUCTION.contains("Do not call tools"));
    assert!(FORCED_FINALIZATION_INSTRUCTION.contains("tool-call syntax"));
    assert!(FORCED_FINALIZATION_INSTRUCTION.contains("Start directly with the answer"));
}

#[test]
fn salvage_finalization_prompt_rejects_planning_only_answers() {
    assert!(SALVAGE_FINALIZATION_INSTRUCTION.contains("user-visible final answer"));
    assert!(SALVAGE_FINALIZATION_INSTRUCTION.contains("assistant response body"));
    assert!(SALVAGE_FINALIZATION_INSTRUCTION.contains("Do not call tools"));
    assert!(SALVAGE_FINALIZATION_INSTRUCTION.contains("planning sentence"));
}

fn finalization_reasoning_provider() -> ScriptedProvider {
    ScriptedProvider::new("finalization-reasoning-provider", |_, request| {
        assert_eq!(
            request.reasoning_effort, None,
            "final-answer phase must use the visible response channel"
        );
        assert!(
            request.tools.as_ref().is_none_or(Vec::is_empty),
            "final-answer phase must not include tool definitions"
        );
        assert!(
            matches!(
                request.messages.last().map(|message| message.role),
                Some(Role::User)
            ),
            "final-answer phase instruction must remain the latest user turn"
        );
        Ok(stop_response(
            request.model,
            "Visible final answer from existing evidence.",
        ))
    })
}

#[tokio::test]
async fn forced_finalization_disables_reasoning_effort_for_visible_answer_phase() {
    let provider = Arc::new(finalization_reasoning_provider());

    let request = finalization_request(
        vec![ChatMessage::user("Analyze the project.")],
        "mock-model".to_string(),
        None,
        0,
        finalization_instruction(&ForcedFinalizationCause::RepeatedReadOnlyInvestigation),
        None,
    );
    let result = execute_general_turn_step(request, provider.clone())
        .await
        .expect("forced finalization should succeed");

    assert_eq!(result.text, "Visible final answer from existing evidence.");
    assert_eq!(provider.round.load(Ordering::SeqCst), 1);
}
