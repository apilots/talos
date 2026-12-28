use super::*;
use std::time::{Duration, Instant};

#[test]
fn build_turn_execution_metrics_includes_elapsed_duration() {
    let mut state = GeneralTurnLoopState::new(Box::default());
    state.started_at = Instant::now() - Duration::from_millis(5);
    state.context.last_model_usage = TokenUsage {
        input_tokens: 42,
        output_tokens: 8,
        total_tokens: 50,
        ..Default::default()
    };
    let metrics = build_turn_execution_metrics(&state, StopReason::EndTurn);

    assert!(metrics.duration_ms.is_some());
}
