use super::*;
use crate::test_support::start_turn_request;

#[tokio::test]
async fn submit_start_turn_records_completed_turn_progress() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    let (service, _event_service, store, _message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;

    let before = store.get_session_record("s1").await.unwrap().unwrap();
    submit_test_start(
        &service,
        test_session(),
        start_turn_request("s1", "hello"),
        None,
    )
    .await
    .expect("message should be submitted");

    assert!(matches!(
        agent_execution
            .stream_requests
            .lock()
            .unwrap()
            .last()
            .map(|request| request.context.session.agent_id.as_str()),
        Some("default")
    ));
    assert_eq!(progress(&service, &agent_execution).await, 2);
    let binding = store.get_session_record("s1").await.unwrap().unwrap();
    assert_eq!(binding, before);
}

async fn progress(service: &TurnService, execution: &RecordingAgentExecution) -> u64 {
    tokio::time::timeout(Duration::from_secs(5), service.drain_execution_delivery())
        .await
        .unwrap();
    let journal = execution.worker_store.lock().unwrap().clone().unwrap();
    let record = test_session();
    journal
        .session_display(
            &record.user_id,
            agent_protocol::SessionDisplayRequest {
                session_id: record.id,
                agent_id: record.agent_id,
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .statistics
        .unwrap()
        .message_count
}

#[tokio::test]
async fn cancelled_turn_does_not_advance_session_progress() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    agent_execution
        .completed_stop_reason
        .lock()
        .unwrap()
        .replace(StopReason::Cancelled);
    let (service, _event_service, store, _message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;

    submit_test_start(
        &service,
        test_session(),
        start_turn_request("s1", "hello"),
        None,
    )
    .await
    .expect("cancelled turn should complete its command lifecycle");

    assert_eq!(progress(&service, &agent_execution).await, 0);
}
