use super::*;
use talos_agent_api::{ActiveTurnState, AgentTurnRef};

#[tokio::test]
async fn waiting_continuation_survives_manager_restart_without_reissuing_input() {
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    seed_execution_fixture(
        &service,
        store.as_ref(),
        execution.as_ref(),
        pending_dynamic_action_events(Some("tool-original")),
    )
    .await;
    service.reconcile_execution_events("s1").await.unwrap();
    assert!(execution.stream_requests.lock().unwrap().is_empty());
    assert_eq!(
        execution_journal(&execution)
            .active_turn_state("s1")
            .await
            .unwrap()
            .unwrap()
            .1,
        ActiveTurnState::WaitingForInput
    );
}

async fn restarted_manager() -> (
    TurnService,
    Arc<RecordingAgentExecution>,
    Arc<SqliteSessionStore>,
    AgentTurnRef,
) {
    let execution = Arc::new(RecordingAgentExecution::default());
    *execution.hold_running_turn.lock().unwrap() = true;
    let (mut service, events, store, queue) = test_service(execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    queue.add("s1", test_user_input("running")).unwrap();
    start_next_queued(&service).await.unwrap();
    service.reconcile_execution_events("s1").await.unwrap();
    let (active, _) = execution_journal(&execution)
        .active_turn_state("s1")
        .await
        .unwrap()
        .unwrap();
    service.execution = AgentExecutionDriver::new(
        service.execution.coordinator.clone(),
        events,
        service.execution.sessions.clone(),
    );
    (service, execution, store, active)
}

#[tokio::test]
async fn manager_restart_observes_running_execution_without_interrupting_or_resubmitting() {
    let (service, execution, _store, active) = restarted_manager().await;
    service.reconcile_execution_events("s1").await.unwrap();
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
    assert_eq!(
        execution_journal(&execution)
            .active_turn_state("s1")
            .await
            .unwrap()
            .unwrap()
            .0,
        active
    );
}

#[tokio::test]
async fn recover_active_turn_returns_session_held_without_projecting_foreign_execution_events() {
    use talos_error::{ErrorCode, SessionOwnerKind};
    use talos_run_control::SessionOwner;

    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    let locks = tempfile::tempdir().unwrap();
    let tui = SessionOwner::new(locks.path(), SessionOwnerKind::Tui);
    let _lease = tui.pin("s1").unwrap();
    let identity = AgentTurnRef::new("s1", "foreign-turn");
    let input =
        completed_agent_user_input(&identity.turn_id, "message-1", test_user_input("run"), 1)
            .unwrap();
    seed_execution_fixture(
        &service,
        store.as_ref(),
        execution.as_ref(),
        canonical_user_admission(identity, input, 1, true),
    )
    .await;
    let (active, _) = execution_journal(&execution)
        .active_turn_state("s1")
        .await
        .unwrap()
        .unwrap();
    let projected = service
        .execution
        .event_service
        .delivery_cursor("s1")
        .await
        .unwrap()
        .unwrap();
    // Leave a terminal in the execution journal, beyond the product's active-turn cursor.
    fail_execution_fixture(execution.as_ref(), ErrorCode::InternalError).await;
    service.set_session_owner(SessionOwner::new(locks.path(), SessionOwnerKind::Desktop));

    let failure = service.reconcile_execution_events("s1").await.unwrap_err();
    assert_eq!(failure.error_code(), ErrorCode::SessionHeld);
    assert_eq!(
        service
            .execution
            .event_service
            .delivery_cursor("s1")
            .await
            .unwrap(),
        Some(projected)
    );
    let events = execution_journal(&execution)
        .turn_events(&active)
        .await
        .unwrap();
    assert!(events.last().unwrap().payload.is_terminal());
    assert!(service
        .execution
        .event_service
        .pending_settlements("s1")
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn unconfirmed_cursor_without_execution_facts_cannot_manufacture_a_terminal() {
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    let session = service
        .execution
        .sessions
        .build_agent_session_context(&test_session())
        .await
        .unwrap();
    let failure = execution_journal(&execution)
        .read_events(agent_protocol::AgentSessionEventsParams {
            session,
            after_cursor: Some(agent_protocol::AgentSessionEventCursor {
                session_id: "s1".into(),
                generation: 0,
                offset: 1,
            }),
            limit: 1,
        })
        .await
        .unwrap_err();
    assert_eq!(failure.error_code(), talos_error::ErrorCode::InvalidCursor);
    service.reconcile_execution_events("s1").await.unwrap();
    assert!(execution_journal(&execution)
        .session_scope("s1")
        .await
        .unwrap()
        .is_none());
    assert!(service
        .execution
        .event_service
        .pending_settlements("s1")
        .await
        .unwrap()
        .is_empty());
    assert!(execution.stream_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn released_session_owner_lock_does_not_terminate_a_running_execution() {
    let (service, execution, _store, active) = restarted_manager().await;
    let directory = tempfile::tempdir().unwrap();
    service.set_session_owner(talos_run_control::SessionOwner::new(
        directory.path(),
        talos_error::SessionOwnerKind::Tui,
    ));
    service.reconcile_execution_events("s1").await.unwrap();
    assert_eq!(
        execution_journal(&execution)
            .active_turn_state("s1")
            .await
            .unwrap()
            .unwrap()
            .0,
        active
    );
}
