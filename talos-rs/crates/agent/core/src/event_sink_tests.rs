use super::*;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlockDeltaContent, AgentTurnStarted,
    AgentUserContent,
};

#[tokio::test]
async fn pipeline_separates_admission_from_provider_progress() {
    let (pipeline, sink, mut progress) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    let admission = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .expect("record Turn admission");
    assert_eq!(admission.sequence, 1);
    assert!(matches!(
        progress.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));

    let message = sink
        .start_message(AgentMessageRole::Agent)
        .await
        .expect("start Provider message");
    let block = sink
        .start_block(
            &message,
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::FinalAnswer,
                text: String::new(),
            }),
        )
        .await
        .expect("start Provider block");
    sink.append_block_delta(
        &block,
        AgentMessageBlockDeltaContent::Text("done".to_string()),
    )
    .await
    .expect("append text delta");
    sink.complete_block(&block, AgentMessageBlockStatus::Completed)
        .await
        .expect("complete block");
    sink.complete_message(&message, AgentMessageStatus::Completed)
        .await
        .expect("complete message");

    let mut events = Vec::new();
    while events.len() < 5 {
        events.push(progress.recv().await.expect("Provider progress event"));
    }
    assert_eq!(
        events
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        vec![2, 3, 4, 5, 6]
    );
    assert_eq!(
        pipeline.checkpoint().await.messages[0].blocks[0].content,
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "done".to_string(),
        })
    );
}

#[tokio::test]
async fn a_concurrent_publisher_cannot_split_a_backpressured_batch() {
    let (pipeline, sink, mut progress) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let message = sink.start_message(AgentMessageRole::Agent).await.unwrap();
    let block = sink
        .start_block(
            &message,
            AgentMessageBlockContent::Reasoning(talos_agent_api::AgentReasoning {
                text: String::new(),
            }),
        )
        .await
        .unwrap();
    // Leave the two start events queued and force both publishers to wait for space.
    let sender = pipeline.inner.state.lock().await.event_tx.clone();
    let _occupied = sender.reserve_many(progress.capacity()).await.unwrap();
    let other = sink.clone();
    let (batch, metrics, sequences) = tokio::join!(
        biased;
        sink.append_text_deltas(&block, vec!["a".into(), "b".into()]),
        other.update_metrics(AgentRunMetrics::default()),
        async {
            let mut sequences = Vec::new();
            for _ in 0..5 {
                sequences.push(progress.recv().await.unwrap().sequence);
            }
            sequences
        }
    );
    batch.unwrap();
    metrics.unwrap();
    assert_eq!(sequences, [2, 3, 4, 5, 6]);
}

#[tokio::test]
async fn provider_sink_cannot_create_user_lifecycle() {
    let (pipeline, sink, _progress) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();

    let error = sink
        .start_message(AgentMessageRole::User)
        .await
        .expect_err("Provider must not create trusted User messages");

    assert!(error.diagnostic_message().contains("cannot create User"));
}

#[tokio::test]
async fn handles_cannot_cross_event_sinks() {
    let (first_pipeline, first_sink, _first_progress) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    first_pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let first_message = first_sink
        .start_message(AgentMessageRole::Agent)
        .await
        .unwrap();

    let (second_pipeline, second_sink, _second_progress) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-2", "turn-2"));
    second_pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();

    let error = second_sink
        .complete_message(&first_message, AgentMessageStatus::Completed)
        .await
        .expect_err("message handle must remain scoped to its sink");

    assert!(error.diagnostic_message().contains("another event sink"));
}

#[tokio::test]
async fn user_admission_reservation_blocks_progress_until_commit() {
    let (pipeline, sink, mut progress) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (admission, reservation) = pipeline
        .reserve_input(completed_user_message(), false)
        .await
        .expect("reserve User admission");

    let task = tokio::spawn(async move { sink.start_message(AgentMessageRole::Agent).await });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), progress.recv())
            .await
            .is_err()
    );

    reservation.commit().await.expect("commit admission");
    task.await
        .expect("join Provider event")
        .expect("start Provider message");
    assert_eq!(
        admission
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        vec![2, 3]
    );
    assert_eq!(
        progress.recv().await.expect("Provider progress").sequence,
        4
    );
}

#[tokio::test]
async fn concurrent_user_admissions_share_one_ordered_reservation() {
    let (pipeline, _, _) = AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (_, first) = pipeline
        .reserve_input(completed_user_message(), false)
        .await
        .unwrap();
    let mut next = completed_user_message();
    next.message_id = "message-user-2".into();
    let (second, committed) = tokio::join!(biased;
        pipeline.reserve_input(next, false),
        first.commit()
    );
    committed.unwrap();
    let (facts, receipt) = second.unwrap();
    assert_eq!(facts[0].sequence, 4);
    receipt.commit().await.unwrap();
}

#[tokio::test]
async fn dropped_user_admission_restores_reducer_sequence() {
    let (pipeline, sink, mut progress) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (_, reservation) = pipeline
        .reserve_input(completed_user_message(), false)
        .await
        .expect("reserve User admission");

    drop(reservation);
    pipeline.wait_until_unreserved().await;
    sink.start_message(AgentMessageRole::Agent)
        .await
        .expect("start Provider message");

    assert_eq!(
        progress.recv().await.expect("Provider progress").sequence,
        2
    );
    assert!(pipeline
        .checkpoint()
        .await
        .messages
        .iter()
        .all(|message| message.role != AgentMessageRole::User));
}

#[tokio::test]
async fn user_admission_is_deterministic_for_continuation_claim_retry() {
    let input = AgentMessage {
        message_id: "message-user-1".to_string(),
        turn_id: "turn-1".to_string(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: "block-user-1".to_string(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "continue".to_string(),
            }),
            started_at: 20,
            completed_at: Some(21),
        }],
        created_at: 19,
        completed_at: Some(22),
    };
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let (first, _, _) = AgentEventPipeline::fresh(identity.clone());
    first
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let first_events = first.record_user_message(input.clone()).await.unwrap();
    let (second, _, _) = AgentEventPipeline::fresh(identity);
    second
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let second_events = second.record_user_message(input).await.unwrap();

    assert_eq!(first_events, second_events);
    assert_eq!(
        first_events
            .iter()
            .map(|event| event.occurred_at)
            .collect::<Vec<_>>(),
        vec![19, 20, 21, 22]
    );
}

fn completed_user_message() -> AgentMessage {
    AgentMessage {
        message_id: "message-user-1".to_string(),
        turn_id: "turn-1".to_string(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: Vec::new(),
        created_at: 1,
        completed_at: Some(1),
    }
}

#[tokio::test]
async fn message_snapshots_replace_clear_and_replay_before_more_chunks() {
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let (pipeline, sink, mut progress) = AgentEventPipeline::fresh(identity.clone());
    let admission = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let message = sink.start_message(AgentMessageRole::Agent).await.unwrap();
    let text = |text: &str| {
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: text.into(),
        })
    };
    let obsolete = sink
        .start_block(&message, text("provisional"))
        .await
        .unwrap();
    let replacement = sink
        .replace_message_blocks(&message, vec![text("authoritative")])
        .await
        .unwrap();
    sink.append_block_delta(
        &replacement[0],
        AgentMessageBlockDeltaContent::Text(" tail".into()),
    )
    .await
    .unwrap();
    assert_eq!(
        pipeline.checkpoint().await.messages[0].blocks[0].content,
        text("authoritative tail")
    );
    assert!(sink
        .append_block_delta(
            &obsolete,
            AgentMessageBlockDeltaContent::Text("stale".into())
        )
        .await
        .is_err());
    assert!(sink
        .replace_message_blocks(&message, vec![])
        .await
        .unwrap()
        .is_empty());
    assert!(pipeline.checkpoint().await.messages[0].blocks.is_empty());
    let replacement = sink
        .replace_message_blocks(&message, vec![text("")])
        .await
        .unwrap();
    sink.append_block_delta(
        &replacement[0],
        AgentMessageBlockDeltaContent::Text("after clear".into()),
    )
    .await
    .unwrap();
    sink.complete_block(&replacement[0], AgentMessageBlockStatus::Completed)
        .await
        .unwrap();
    sink.complete_message(&message, AgentMessageStatus::Completed)
        .await
        .unwrap();

    let mut replay = AgentEventReducer::new(identity);
    replay.apply(admission).unwrap();
    let mut saw_empty = false;
    while let Ok(event) = progress.try_recv() {
        let event = serde_json::from_str(&serde_json::to_string(&event).unwrap()).unwrap();
        if matches!(&event, AgentEvent { payload: AgentEventPayload::MessageSnapshot(message), .. } if message.blocks.is_empty())
        {
            saw_empty = true;
        }
        replay.apply(event).unwrap();
    }
    assert!(saw_empty);
    assert_eq!(replay.checkpoint(), pipeline.checkpoint().await);
    assert_eq!(
        replay.checkpoint().messages[0].blocks[0].content,
        text("after clear")
    );
}

#[tokio::test]
async fn model_boundary_waits_for_admission_and_seals_only_after_the_last_input() {
    let (pipeline, sink, _events) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (sender, mut receiver) = crate::SessionTurnInputReceiver::channel();
    let mut first = completed_user_message();
    first.message_id = format!("{}first", AgentMessage::SUBAGENT_REPORT_PREFIX);
    let mut second = first.clone();
    second.message_id = format!("{}second", AgentMessage::SUBAGENT_REPORT_PREFIX);
    let (_, reservation) = pipeline.reserve_input(first.clone(), false).await.unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let pending = sender.pending_reports();
    let publish = sender
        .reserve(first.clone(), move |ack| {
            let _ = tx.send(ack);
        })
        .unwrap();
    assert_eq!(*pending.borrow(), 0);
    receiver.restore_deferred_reports(2);
    assert_eq!(*pending.borrow(), 2);
    let (deliveries, ()) = tokio::join!(biased;
        receiver.drain_admitted(&sink, talos_run_control::InputBoundary::FinalAnswer),
        async {
            publish();
            reservation.commit().await.unwrap();
        }
    );
    let (deliveries, has_steering) = deliveries.unwrap();
    assert!(!has_steering);
    assert_eq!(deliveries.len(), 1);
    let delivery = deliveries.into_iter().next().unwrap();
    assert_eq!(delivery.input(), &first);
    assert!(delivery.input().is_subagent_report());
    assert_eq!(*pending.borrow(), 1);
    delivery.accept();
    assert_eq!(*pending.borrow(), 0);
    assert!(!sender.pending_reports().has_changed().unwrap());
    rx.await.unwrap().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    sender
        .reserve(second, move |ack| {
            let _ = tx.send(ack);
        })
        .unwrap()();
    drop(
        receiver
            .drain_admitted(&sink, talos_run_control::InputBoundary::Waiting)
            .await
            .unwrap(),
    );
    assert!(rx.await.unwrap().is_err());
    assert_eq!(*pending.borrow(), 0);
    assert!(sender.reserve(first, |_| {}).is_err());
}
