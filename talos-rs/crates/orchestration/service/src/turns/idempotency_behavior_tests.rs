use super::*;
use crate::test_support::start_turn_request;

#[tokio::test]
async fn concurrent_idempotent_submission_does_not_start_a_second_execution() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    *agent_execution.hold_running_turn.lock().unwrap() = true;
    let (service, _event_service, store, _message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    let request = start_turn_request("s1", "hello");
    // Race after both callers have missed the initial execution lookup.
    let submit = || {
        let prepared = service
            .prepare_start_turn(
                &request,
                talos_types::AgentProviderKind::Kernel,
                None,
                Some("in-progress"),
            )
            .unwrap();
        service.submit_start_turn(test_session(), request.clone(), prepared)
    };
    let (first, concurrent) = tokio::join!(submit(), submit());
    let first = first.unwrap();
    assert_eq!(concurrent.unwrap(), first);
    wait_for_stream_requests(&agent_execution, 1).await;
    let replay = submit_test_start(&service, test_session(), request, Some("in-progress"))
        .await
        .unwrap();
    assert_eq!(replay, first);
    assert_eq!(agent_execution.stream_requests.lock().unwrap().len(), 1);
    *agent_execution.hold_running_turn.lock().unwrap() = false;
    agent_execution.finish_turn.notify_one();
}
