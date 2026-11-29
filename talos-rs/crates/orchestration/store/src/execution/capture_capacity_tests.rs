use super::*;

#[tokio::test]
async fn larger_capture_survives_store_and_wire_round_trip_and_rejects_overflow() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    admit(&store).await;
    let (mut capture, _) = history_supplement();
    capture.payloads.clear();
    let mut request = capture.requests.remove(0);
    request.prompt = None;
    request.request.model_id = "model".repeat(800);
    for index in 0..96 {
        let mut item = request.clone();
        item.request.model_request_id = format!("request-{index}");
        item.request.ordinal = index + 1;
        capture.requests.push(item);
    }
    assert!(serde_json::to_vec(&capture).unwrap().len() > 256 * 1024);
    store.append_supplement(capture.clone()).await.unwrap();

    let mut overflow = capture.clone();
    for (index, detail) in overflow.requests.iter_mut().enumerate() {
        detail.request.model_request_id = format!("overflow-{index}");
        detail.request.model_id = "model".repeat(2400);
    }
    let error = store.append_supplement(overflow).await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::SessionBudgetExceeded);

    store
        .append(
            &session(),
            vec![event(
                2,
                AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
                    error: TalosError::new(ErrorCode::Cancelled, "Cancelled.").to_api_error(),
                    retryable: false,
                }),
            )],
            &checkpoint(2),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    let page = store
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    let decoded = agent_protocol::execution_events_pb::decode_page(
        agent_protocol::execution_events_pb::encode_page(page).unwrap(),
    )
    .unwrap();
    assert_eq!(
        decoded.events.last().unwrap().history_supplement.as_ref(),
        Some(&capture),
    );
}
