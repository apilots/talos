use super::*;

#[tokio::test]
async fn maximum_execution_event_can_be_paged_and_overflow_is_rejected_atomically() {
    let directory = tempfile::tempdir().unwrap();
    let store =
        WorkerExecutionStore::open(&directory.path().join("worker.sqlite"), &Default::default())
            .await
            .unwrap();
    admit(&store).await;
    let AgentExecutionCommand::Input { params } = command() else {
        unreachable!()
    };
    let mut message = params.input;
    message.blocks = vec![talos_agent_api::AgentMessageBlock {
        block_id: "block".into(),
        status: talos_agent_api::AgentMessageBlockStatus::Completed,
        content: talos_agent_api::AgentMessageBlockContent::UserContent(
            talos_agent_api::AgentUserContent::Text {
                text: String::new(),
            },
        ),
        started_at: 1,
        completed_at: Some(1),
    }];
    let fact = agent_protocol::AgentCommittedEvent {
        execution_purpose: agent_protocol::AgentExecutionPurpose::Turn,
        history_supplement: None,
        execution_model: None,
        cursor: agent_protocol::AgentSessionEventCursor {
            session_id: session().session_id,
            generation: 0,
            offset: i64::MAX,
        },
        event: event(2, AgentEventPayload::MessageCompleted(message.clone())),
        settlement: None,
        automation_input: None,
        command: None,
    };
    let overhead = serde_json::to_vec(&fact).unwrap().len();
    message.blocks[0].content = talos_agent_api::AgentMessageBlockContent::UserContent(
        talos_agent_api::AgentUserContent::Text {
            text: "x".repeat(agent_protocol::MAX_EXECUTION_EVENT_BYTES - overhead),
        },
    );
    let mut started = message.clone();
    started.blocks.clear();
    started.status = AgentMessageStatus::InProgress;
    started.completed_at = None;
    let mut running_block = message.blocks[0].clone();
    running_block.status = talos_agent_api::AgentMessageBlockStatus::Running;
    running_block.completed_at = None;
    store
        .append(
            &session(),
            vec![
                event(
                    2,
                    AgentEventPayload::MessageStarted(talos_agent_api::AgentMessageStarted {
                        message: started,
                    }),
                ),
                event(
                    3,
                    AgentEventPayload::MessageBlockStarted(
                        talos_agent_api::AgentMessageBlockStarted {
                            message_id: message.message_id.clone(),
                            block: running_block,
                        },
                    ),
                ),
                event(
                    4,
                    AgentEventPayload::MessageBlockCompleted(
                        talos_agent_api::AgentMessageBlockCompleted {
                            message_id: message.message_id.clone(),
                            block: message.blocks[0].clone(),
                        },
                    ),
                ),
                event(5, AgentEventPayload::MessageCompleted(message.clone())),
            ],
            &checkpoint(5),
            None,
        )
        .await
        .unwrap();
    let mut before = None;
    for _ in 0..4 {
        let page = store
            .read_events(AgentSessionEventsParams {
                session: session(),
                after_cursor: before,
                limit: 1,
            })
            .await
            .unwrap();
        assert_eq!(page.events.len(), 1);
        before = Some(page.next_cursor);
    }
    let before = before.unwrap();
    let page = store
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: Some(before.clone()),
            limit: 1,
        })
        .await
        .unwrap();
    assert!(page.next_cursor.offset > before.offset);
    assert_eq!(page.events.len(), 1);
    assert!(!page.has_more);
    let decoded = agent_protocol::execution_events_pb::decode_page(
        agent_protocol::execution_events_pb::encode_page(page.clone()).unwrap(),
    )
    .unwrap();
    assert_eq!(decoded, page);

    let talos_agent_api::AgentMessageBlockContent::UserContent(
        talos_agent_api::AgentUserContent::Text { text },
    ) = &mut message.blocks[0].content
    else {
        unreachable!()
    };
    text.push('x');
    let error = store
        .append(
            &session(),
            vec![event(6, AgentEventPayload::MessageCompleted(message))],
            &checkpoint(6),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
    let after = store
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: Some(page.next_cursor),
            limit: 1,
        })
        .await
        .unwrap();
    assert!(after.events.is_empty());
    assert!(!after.has_more);
    assert_eq!(
        store
            .checkpoint(&fact.event.identity)
            .await
            .unwrap()
            .unwrap()
            .last_sequence,
        5
    );
}

#[tokio::test]
async fn larger_capture_survives_store_and_wire_round_trip_and_rejects_overflow() {
    let directory = tempfile::tempdir().unwrap();
    let store =
        WorkerExecutionStore::open(&directory.path().join("worker.sqlite"), &Default::default())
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
