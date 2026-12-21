use super::*;

#[tokio::test]
async fn waiting_interrupt_discards_usage_without_dispatching_the_queue() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, queue) = test_service_with_storage(
        execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(&service, store.clone()).await;
    seed_worker_fixture(
        &service,
        store.as_ref(),
        execution.as_ref(),
        pending_dynamic_action_events(None),
    )
    .await;
    let journal = worker_journal(&execution);
    let profile = journal.profile_store();
    let session = test_session();
    profile
        .record_turn_usage(talos_agent_store::profile::TurnUsageUpdate {
            user_id: session.user_id.clone(),
            session_id: session.id.clone(),
            turn_id: "turn-original".to_string(),
            request_id: "request-waiting".to_string(),
            model_ref: session.conf.model_selection.clone().unwrap().model_ref,
            usage: talos_types::TokenUsage {
                input_tokens: 2,
                total_tokens: 2,
                ..Default::default()
            },
            usage_available: true,
            stop_reason: StopReason::WaitingUserAction,
            timezone: "UTC".to_string(),
            completed_at_ms: 1000,
            usage_date: "2026-09-05".to_string(),
        })
        .await
        .unwrap();
    queue.add(&session.id, test_user_input("next")).unwrap();
    let outcome = service
        .interrupt_canonical_turn(&session, "turn-original")
        .await
        .unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM profile_turn_usage WHERE session_id = 's1'")
            .fetch_one(talos_agent_store::test_fixtures::pool(&journal))
            .await
            .unwrap();
    assert_eq!(
        (
            outcome,
            count,
            queue.list("s1").unwrap().messages.len(),
            execution.stream_requests.lock().unwrap().len()
        ),
        (AgentInterruptOutcome::Cancelled, 0, 1, 0),
    );
    assert!(worker_journal(&execution)
        .active_turn_state("s1")
        .await
        .unwrap()
        .is_none());
}
