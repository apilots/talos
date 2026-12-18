//! First automatic admission uses existing definition timestamps and cancellation.
use super::*;

pub(super) async fn create(
    service: &TalosService,
    action: AutomationAction,
) -> AutomationControlResult {
    service
        .execute_automation(
            &Actor::regular("alice"),
            AutomationRequest {
                session_id: "alice".into(),
                action,
            },
        )
        .await
        .unwrap()
}
#[tokio::test]
async fn original_scan_admits_only_due_initial_goal_once() {
    let (service, store) = fixture().await;
    store
        .automation_store()
        .create_goal(&goal("g", "alice", GoalStatus::Active), None)
        .await
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    service.automation_worker().scan_all(now).await.unwrap();
    let active = store.get_agent_active_turn("alice").await.unwrap().unwrap();
    assert_eq!(
        store
            .automation_store()
            .goal("g")
            .await
            .unwrap()
            .latest_turn_id,
        Some(active.identity.turn_id.clone())
    );
    service.automation_worker().scan_all(now + 1).await.unwrap();
    assert_eq!(
        store
            .get_agent_active_turn("alice")
            .await
            .unwrap()
            .unwrap()
            .identity,
        active.identity
    );
}

#[tokio::test]
async fn initial_loop_due_scan_admits_once_then_uses_original_minute_cadence() {
    let (service, store) = fixture().await;
    let deadline = chrono::Utc::now().timestamp();
    let mut task = task("due-loop", LoopSchedule::FixedInterval { minutes: 1 });
    task.created_at = deadline - AUTOMATION_INITIAL_DELAY_SECONDS;
    task.next_due_at = Some(deadline);
    store.automation_store().create_loop(&task).await.unwrap();
    service
        .automation_worker()
        .scan_all(deadline - 1)
        .await
        .unwrap();
    assert!(store
        .get_agent_active_turn("alice")
        .await
        .unwrap()
        .is_none());
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());
    service
        .automation_worker()
        .scan_all(deadline)
        .await
        .unwrap();
    let active = store.get_agent_active_turn("alice").await.unwrap().unwrap();
    assert_eq!(
        store
            .automation_store()
            .loop_task(&task.id)
            .await
            .unwrap()
            .latest_turn_id,
        Some(active.identity.turn_id.clone())
    );
    assert!(service
        .message_queue
        .list("alice")
        .unwrap()
        .messages
        .is_empty());
    service
        .automation_worker()
        .scan_all(deadline + 1)
        .await
        .unwrap();
    assert_eq!(
        store
            .get_agent_active_turn("alice")
            .await
            .unwrap()
            .unwrap()
            .identity,
        active.identity
    );
    let terminal = crate::test_support::canonical_event(
        active.identity.clone(),
        u64::try_from(active.last_event_seq).unwrap() + 1,
        chrono::Utc::now().timestamp(),
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    service
        .automation_worker()
        .settle(&terminal, Some(&Default::default()))
        .await
        .unwrap();
    let after = store.automation_store().loop_task(&task.id).await.unwrap();
    assert_eq!(after.next_due_at, Some(terminal.occurred_at + 60));
}
