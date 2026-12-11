use super::*;
use crate::test_support::commit_test_running_turn;
use talos_agent_api::{ActiveTurnState, AgentTurnRef};

#[tokio::test]
async fn waiting_continuation_survives_manager_restart_without_reissuing_input() {
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    create_test_session_record(store.clone()).await;
    seed_worker_fixture(
        &service,
        store.as_ref(),
        execution.as_ref(),
        pending_dynamic_action_events(Some("tool-original")),
    )
    .await;
    let active = store.get_agent_active_turn("s1").await.unwrap().unwrap();
    service
        .recover_active_turn(test_session(), active, /*dispatch*/ true)
        .await
        .unwrap();
    assert!(execution.stream_requests.lock().unwrap().is_empty());
    assert_eq!(
        store
            .get_agent_active_turn("s1")
            .await
            .unwrap()
            .unwrap()
            .state,
        ActiveTurnState::WaitingForInput
    );
}

#[tokio::test]
async fn manager_restart_observes_running_worker_without_interrupting_or_resubmitting() {
    let execution = Arc::new(RecordingAgentExecution::default());
    *execution.hold_running_turn.lock().unwrap() = true;
    let (mut service, events, store, queue) = test_service(execution.clone()).await;
    create_test_session_record(store.clone()).await;
    queue.add("s1", test_user_input("running")).unwrap();
    service.try_dispatch_next("s1").await.unwrap().unwrap();
    service.reconcile_worker_events("s1").await.unwrap();
    let active = store.get_agent_active_turn("s1").await.unwrap().unwrap();
    service.execution = AgentExecutionDriver::new(
        service.execution.coordinator.clone(),
        store.clone(),
        events.clone(),
        service.execution.sessions.clone(),
    );
    service
        .recover_active_turn(test_session(), active.clone(), /*dispatch*/ true)
        .await
        .unwrap();
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
    assert_eq!(
        store
            .get_agent_active_turn("s1")
            .await
            .unwrap()
            .unwrap()
            .identity,
        active.identity
    );
}

#[tokio::test]
async fn recover_active_turn_returns_session_held_without_projecting_foreign_worker_events() {
    use talos_agent::{SessionOwner, SessionScanScope};
    use talos_error::{ErrorCode, SessionOwnerKind};

    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    create_test_session_record(store.clone()).await;
    let locks = tempfile::tempdir().unwrap();
    let tui = SessionOwner::new(
        locks.path(),
        SessionOwnerKind::Tui,
        SessionScanScope::Selected,
    );
    tui.select_for_scan("s1");
    let _lease = tui.pin("s1").unwrap();
    let identity = AgentTurnRef::new("s1", "foreign-turn");
    let input =
        completed_agent_user_input(&identity.turn_id, "message-1", test_user_input("run"), 1)
            .unwrap();
    seed_worker_fixture(
        &service,
        store.as_ref(),
        execution.as_ref(),
        canonical_user_admission(identity, input, 1, true),
    )
    .await;
    let active = store.get_agent_active_turn("s1").await.unwrap().unwrap();
    let projected = store.worker_event_cursor("s1").await.unwrap().unwrap();
    // Leave a terminal in the Worker journal, beyond the product's active-turn cursor.
    fail_worker_fixture(execution.as_ref(), ErrorCode::InternalError).await;
    service.set_session_owner(SessionOwner::new(
        locks.path(),
        SessionOwnerKind::Desktop,
        SessionScanScope::All,
    ));

    let failure = service
        .recover_active_turn(test_session(), active.clone(), /*dispatch*/ true)
        .await
        .unwrap_err();
    assert_eq!(failure.error_code(), ErrorCode::SessionHeld);
    assert_eq!(
        store.worker_event_cursor("s1").await.unwrap(),
        Some(projected)
    );
    assert_eq!(
        store.get_agent_active_turn("s1").await.unwrap(),
        Some(active)
    );
    assert!(store
        .get_latest_agent_terminal_event("s1")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn product_history_without_worker_facts_cannot_manufacture_a_terminal() {
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    create_test_session_record(store.clone()).await;
    let identity = AgentTurnRef::new("s1", "unconfirmed");
    let input = completed_agent_user_input(
        &identity.turn_id,
        "message-unconfirmed",
        test_user_input("run"),
        1,
    )
    .unwrap();
    let admitted = commit_test_running_turn(store.as_ref(), identity.clone(), input).await;
    let failure = service
        .recover_active_turn(
            test_session(),
            admitted.active_turn.unwrap(),
            /*dispatch*/ true,
        )
        .await
        .unwrap_err();
    // The Worker rejects a product cursor that has no matching execution facts.
    assert_eq!(failure.error_code(), talos_error::ErrorCode::InvalidCursor);
    assert!(store
        .get_latest_agent_terminal_event("s1")
        .await
        .unwrap()
        .is_none());
    assert!(execution.stream_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn released_node_type_lock_does_not_terminate_a_running_worker() {
    let execution = Arc::new(RecordingAgentExecution::default());
    *execution.hold_running_turn.lock().unwrap() = true;
    let (mut service, events, store, queue) = test_service(execution.clone()).await;
    create_test_session_record(store.clone()).await;
    queue.add("s1", test_user_input("running")).unwrap();
    service.try_dispatch_next("s1").await.unwrap().unwrap();
    service.reconcile_worker_events("s1").await.unwrap();
    let active = store.get_agent_active_turn("s1").await.unwrap().unwrap();
    service.execution = AgentExecutionDriver::new(
        service.execution.coordinator.clone(),
        store.clone(),
        events.clone(),
        service.execution.sessions.clone(),
    );
    let directory = tempfile::tempdir().unwrap();
    service.set_session_owner(talos_agent::SessionOwner::new(
        directory.path(),
        talos_error::SessionOwnerKind::Tui,
        talos_agent::SessionScanScope::Selected,
    ));
    service
        .recover_active_turn(test_session(), active, /*dispatch*/ true)
        .await
        .unwrap();
    assert!(store
        .get_latest_agent_terminal_event("s1")
        .await
        .unwrap()
        .is_none());
}
