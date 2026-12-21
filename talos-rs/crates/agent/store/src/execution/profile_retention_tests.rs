use super::*;
use crate::profile::{ProfileStore, TurnUsageUpdate};
use chrono::{DateTime, Utc};
use talos_types::{ModelRef, StopReason, TokenUsage};

fn update(id: &str, completed_at_ms: i64) -> TurnUsageUpdate {
    TurnUsageUpdate {
        user_id: "user-1".to_string(),
        session_id: format!("session-{id}"),
        turn_id: format!("turn-{id}"),
        request_id: format!("request-{id}"),
        model_ref: ModelRef {
            provider: "anthropic".to_string(),
            id: "claude".to_string(),
        },
        usage: TokenUsage {
            input_tokens: 1,
            output_tokens: 1,
            reasoning_tokens: None,
            total_tokens: 2,
            cache_creation_input_tokens: None,
            cache_read_input_tokens: None,
        },
        usage_available: true,
        stop_reason: StopReason::EndTurn,
        timezone: "UTC".to_string(),
        completed_at_ms,
        usage_date: "2026-07-16".to_string(),
    }
}

#[tokio::test]
async fn retention_stops_after_configured_batch_limit() {
    let directory = tempfile::tempdir().unwrap();
    let execution = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    let store = execution.profile_store();
    for id in ["one", "two", "three"] {
        store.record_turn_usage(update(id, 1_000)).await.unwrap();
    }
    let now = DateTime::<Utc>::from_timestamp(2 * 24 * 60 * 60, 0).unwrap();
    assert_eq!(
        execution
            .retain_profile(
                "user-1",
                agent_protocol::WorkerProfileRetentionRequest {
                    completed_before_ms: now.timestamp_millis() - 24 * 60 * 60 * 1_000,
                    batch_size: 1,
                    max_batches: 2,
                }
            )
            .await
            .unwrap()
            .deleted,
        2
    );

    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM profile_turn_usage")
        .fetch_one(&execution.pool)
        .await
        .unwrap();
    assert_eq!(remaining, 1);
}
