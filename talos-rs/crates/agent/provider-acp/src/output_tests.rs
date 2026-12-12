use super::*;
use talos_agent::{AgentEventPipeline, AgentEventReducer};
use talos_agent_api::{AgentEventPayload, AgentTurnRef, AgentTurnStarted};

#[tokio::test]
async fn ordered_chunks_and_authoritative_replacement_replay_to_the_same_canonical_messages() {
    let identity = AgentTurnRef::new("session", "turn");
    let (pipeline, events, mut receiver) = AgentEventPipeline::fresh(identity.clone());
    let admission = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = TurnOutput {
        events: Some(events),
        messages: BTreeMap::new(),
        tools: BTreeMap::new(),
    };
    for update in [
        schema::SessionUpdate::AgentMessageChunk(schema::ContentChunk::new(
            schema::ContentBlock::from("stale"),
            "message",
        )),
        schema::SessionUpdate::AgentThoughtChunk(schema::ContentChunk::new(
            schema::ContentBlock::from("thinking"),
            "message",
        )),
        schema::SessionUpdate::AgentMessage(
            schema::AgentMessage::new("message")
                .content(vec![schema::ContentBlock::from("answer")]),
        ),
        schema::SessionUpdate::AgentMessageChunk(schema::ContentChunk::new(
            schema::ContentBlock::from("!"),
            "message",
        )),
    ] {
        assert_eq!(output.update(update).await.unwrap(), None);
    }
    for reason in [None, Some(schema::StopReason::EndTurn)] {
        assert_eq!(
            output
                .update(schema::SessionUpdate::StateUpdate(
                    schema::StateUpdate::Idle(schema::IdleStateUpdate::new().stop_reason(reason),)
                ))
                .await
                .unwrap(),
            Some(SessionTurnResult::Completed {
                stop_reason: AgentStopReason::EndTurn
            })
        );
    }
    output.finish(AgentMessageStatus::Completed).await.unwrap();
    let checkpoint = pipeline.checkpoint().await;
    assert_eq!(checkpoint.messages.len(), 2);
    assert_eq!(
        checkpoint.messages[0].blocks[0].content,
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "answer!".into(),
        })
    );
    assert_eq!(
        checkpoint.messages[1].blocks[0].content,
        AgentMessageBlockContent::Reasoning(AgentReasoning {
            text: "thinking".into()
        })
    );
    let mut replay = AgentEventReducer::new(identity);
    replay.apply(admission).unwrap();
    let mut snapshots = 0;
    while let Ok(event) = receiver.try_recv() {
        if matches!(event.payload, AgentEventPayload::MessageSnapshot(_)) {
            snapshots += 1;
        }
        replay.apply(event).unwrap();
    }
    assert_eq!(snapshots, 1);
    assert_eq!(replay.checkpoint(), checkpoint);
}

#[tokio::test]
async fn snapshot_clear_and_completed_tool_survive_later_turn_failure() {
    let (pipeline, events, _receiver) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session", "turn"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = TurnOutput {
        events: Some(events),
        messages: BTreeMap::new(),
        tools: BTreeMap::new(),
    };
    output
        .update(schema::SessionUpdate::AgentMessageChunk(
            schema::ContentChunk::new(schema::ContentBlock::from("clear me"), "answer"),
        ))
        .await
        .unwrap();
    output
        .update(schema::SessionUpdate::AgentMessage(
            schema::AgentMessage::new("answer").content(MaybeUndefined::Null),
        ))
        .await
        .unwrap();
    output
        .update(schema::SessionUpdate::ToolCallUpdate(
            schema::ToolCallUpdate::new("tool")
                .name("read")
                .raw_input(serde_json::json!({"path":"fixture"}))
                .status(schema::ToolCallStatus::InProgress),
        ))
        .await
        .unwrap();
    output
        .update(schema::SessionUpdate::ToolCallUpdate(
            schema::ToolCallUpdate::new("tool")
                .status(schema::ToolCallStatus::Completed)
                .content(vec![schema::ToolCallContent::Content(Box::new(
                    schema::Content::new(schema::ContentBlock::from("result")),
                ))]),
        ))
        .await
        .unwrap();
    output.finish(AgentMessageStatus::Failed).await.unwrap();
    let checkpoint = pipeline.checkpoint().await;
    assert!(checkpoint.messages[0].blocks.is_empty());
    assert_eq!(checkpoint.messages[0].status, AgentMessageStatus::Failed);
    assert_eq!(checkpoint.messages[1].status, AgentMessageStatus::Completed);
    assert!(checkpoint.messages[1]
        .blocks
        .iter()
        .all(|block| block.status == AgentMessageBlockStatus::Completed));
    let AgentMessageBlockContent::ToolCall(call) = &checkpoint.messages[1].blocks[0].content else {
        panic!("Tool call snapshot")
    };
    assert_eq!(call.name, "read");
    assert_eq!(
        call.arguments,
        AgentToolCallArguments::Complete {
            value: ToolArguments::from(serde_json::json!({"path":"fixture"}))
        }
    );
    let AgentMessageBlockContent::ToolResult(result) = &checkpoint.messages[1].blocks[1].content
    else {
        panic!("Tool result snapshot")
    };
    assert_eq!(
        result.content,
        vec![TalosContentItem::Text {
            text: "result".into()
        }]
    );
}

#[tokio::test]
async fn waiting_checkpoint_rebinds_open_output_handles_before_continued_chunks() {
    let identity = AgentTurnRef::new("session", "turn");
    let (pipeline, events, mut receiver) = AgentEventPipeline::fresh(identity.clone());
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = TurnOutput {
        events: Some(events),
        messages: BTreeMap::new(),
        tools: BTreeMap::new(),
    };
    output
        .update(schema::SessionUpdate::AgentMessageChunk(
            schema::ContentChunk::new(schema::ContentBlock::from("before "), "answer"),
        ))
        .await
        .unwrap();
    let checkpoint = pipeline.checkpoint().await;
    output.suspend();
    drop(pipeline);
    while receiver.try_recv().is_ok() {}
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), receiver.recv())
            .await
            .expect("suspended output must release the prior progress stream")
            .is_none()
    );
    let (resumed, events, _receiver) = AgentEventPipeline::resumed(identity, checkpoint).unwrap();
    output.rebind_events(events).unwrap();
    output
        .update(schema::SessionUpdate::AgentMessageChunk(
            schema::ContentChunk::new(schema::ContentBlock::from("reply"), "answer"),
        ))
        .await
        .unwrap();
    output.finish(AgentMessageStatus::Completed).await.unwrap();
    assert_eq!(
        resumed.checkpoint().await.messages[0].blocks[0].content,
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "before reply".into(),
        })
    );
}
