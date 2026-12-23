//! First automatic admission uses existing definition timestamps and cancellation.
use super::*;

#[tokio::test]
async fn initial_loop_due_scan_admits_once_then_uses_original_minute_cadence() {
    let (service, store) = fixture().await;
    let deadline = chrono::Utc::now().timestamp();
    let mut task = task("due-loop", LoopSchedule::FixedInterval { minutes: 1 });
    task.created_at = deadline - AUTOMATION_INITIAL_DELAY_SECONDS;
    task.next_due_at = Some(deadline);
    store.automation_store().create_loop(&task).await.unwrap();
    service
        .automation_harness()
        .scan_all(deadline - 1)
        .await
        .unwrap();
    assert!(store.active_turn().await.is_none());
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());
    service
        .automation_harness()
        .scan_all(deadline)
        .await
        .unwrap();
    let active = store.active_turn().await.unwrap();
    assert_eq!(
        store
            .automation_store()
            .loop_task(&task.id)
            .await
            .unwrap()
            .latest_turn_id,
        Some(active.turn_id.clone())
    );
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());
    service
        .automation_harness()
        .scan_all(deadline + 1)
        .await
        .unwrap();
    assert_eq!(store.active_turn().await.unwrap(), active);
    let terminal = crate::test_support::canonical_event(
        active.clone(),
        store
            .journal
            .turn_events(&active)
            .await
            .unwrap()
            .last()
            .unwrap()
            .sequence
            + 1,
        chrono::Utc::now().timestamp(),
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    service
        .automation_harness()
        .settle(&terminal, Some(&Default::default()))
        .await
        .unwrap();
    let after = store.automation_store().loop_task(&task.id).await.unwrap();
    assert_eq!(after.next_due_at, Some(terminal.occurred_at + 60));
}
