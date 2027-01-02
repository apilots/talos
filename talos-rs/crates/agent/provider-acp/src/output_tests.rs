use super::*;
use talos_agent::{AgentEventPipeline, AgentEventReducer};
use talos_agent_api::{AgentEventPayload, AgentTurnRef, AgentTurnStarted};

async fn started_output() -> (
    AgentTurnRef,
    AgentEventPipeline,
    TurnOutput,
    talos_agent_api::AgentEvent,
    tokio::sync::mpsc::Receiver<talos_agent_api::AgentEvent>,
) {
    let identity = AgentTurnRef::new("session", "turn");
    let (pipeline, events, receiver) = AgentEventPipeline::fresh(identity.clone());
    let admission = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    (
        identity,
        pipeline,
        TurnOutput::new(events),
        admission,
        receiver,
    )
}

fn msg_chunk(id: &str, text: &str) -> schema::SessionUpdate {
    schema::SessionUpdate::AgentMessageChunk(schema::ContentChunk::new(
        schema::ContentBlock::from(text),
        id,
    ))
}

#[tokio::test]
async fn ordered_chunks_and_authoritative_replacement_replay_to_the_same_canonical_messages() {
    let (identity, pipeline, mut output, admission, mut receiver) = started_output().await;
    for update in [
        msg_chunk("message", "stale"),
        schema::SessionUpdate::AgentThoughtChunk(schema::ContentChunk::new(
            schema::ContentBlock::from("thinking"),
            "message",
        )),
        schema::SessionUpdate::AgentMessage(schema::AgentMessage::new("message").content(vec![
            schema::ContentBlock::Resource(schema::EmbeddedResource::new(
                schema::EmbeddedResourceResource::TextResourceContents(
                    schema::TextResourceContents::new("answer", "file:///answer.txt"),
                ),
            )),
        ])),
        msg_chunk("message", "!"),
        msg_chunk("", "before"),
        schema::SessionUpdate::ToolCallUpdate(
            schema::ToolCallUpdate::new("tool").status(schema::ToolCallStatus::Completed),
        ),
        msg_chunk("", "after"),
        msg_chunk("", "!"),
    ] {
        assert_eq!(output.update(None, update).await.unwrap(), None);
    }
    for reason in [None, Some(schema::StopReason::EndTurn)] {
        assert_eq!(
            output
                .update(
                    None,
                    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                        schema::IdleStateUpdate::new().stop_reason(reason),
                    ))
                )
                .await
                .unwrap(),
            Some(SessionTurnResult::Completed {
                stop_reason: AgentStopReason::EndTurn
            })
        );
    }
    output.finish(AgentMessageStatus::Completed).await.unwrap();
    let checkpoint = pipeline.checkpoint().await;
    assert_eq!(checkpoint.messages.len(), 5);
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
    for (index, expected) in [(2, "before"), (4, "after!")] {
        assert!(matches!(
            &checkpoint.messages[index].blocks[0].content,
            AgentMessageBlockContent::AssistantText(text) if text.text == expected
        ));
    }
    assert!(matches!(
        &checkpoint.messages[3].blocks[0].content,
        AgentMessageBlockContent::ToolCall(_)
    ));
    let mut replay = AgentEventReducer::new(identity);
    replay.apply(admission).unwrap();
    let mut snapshots = 0;
    while let Ok(event) = receiver.try_recv() {
        if matches!(event.payload, AgentEventPayload::MessageSnapshot(_)) {
            snapshots += 1;
        }
        replay.apply(event).unwrap();
    }
    assert_eq!(snapshots, 2);
    assert_eq!(replay.checkpoint(), checkpoint);
}

#[tokio::test]
async fn snapshot_clear_and_completed_tool_survive_later_turn_failure() {
    let (_identity, pipeline, mut output, _admission, _receiver) = started_output().await;
    for update in [
        msg_chunk("answer", "clear me"),
        schema::SessionUpdate::AgentMessage(
            schema::AgentMessage::new("answer").content(MaybeUndefined::Null),
        ),
        schema::SessionUpdate::ToolCallUpdate(
            schema::ToolCallUpdate::new("tool")
                .name("read")
                .raw_input(serde_json::json!({"path":"fixture"}))
                .status(schema::ToolCallStatus::InProgress),
        ),
        schema::SessionUpdate::ToolCallUpdate(
            schema::ToolCallUpdate::new("tool")
                .status(schema::ToolCallStatus::Completed)
                .content(vec![schema::ToolCallContent::Content(Box::new(
                    schema::Content::new(schema::ContentBlock::from("result")),
                ))]),
        ),
        schema::SessionUpdate::ToolCallUpdate(
            schema::ToolCallUpdate::new("second").status(schema::ToolCallStatus::Failed),
        ),
    ] {
        output.update(None, update).await.unwrap();
    }
    output
        .update(
            None,
            schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                schema::IdleStateUpdate::new()
                    .stop_reason(schema::StopReason::Error(schema::ErrorStopReason::new())),
            )),
        )
        .await
        .unwrap_err();
    output.finish(AgentMessageStatus::Failed).await.unwrap();
    let checkpoint = pipeline.checkpoint().await;
    assert_eq!(
        checkpoint.metrics,
        talos_agent_api::AgentRunMetrics {
            tool_calls: 2,
            tool_successes: 1,
            tool_errors: 1,
            ..Default::default()
        }
    );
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
    let (identity, pipeline, mut output, _admission, mut receiver) = started_output().await;
    output
        .update(None, msg_chunk("answer", "before "))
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
    output.rebind(events).unwrap();
    output
        .update(None, msg_chunk("answer", "reply"))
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

#[tokio::test]
async fn terminal_replacement_and_chunks_preserve_diff_and_report_only_end_turn_usage() {
    use schema::SessionUpdate::*;
    let (_identity, pipeline, mut output, _admission, _receiver) = started_output().await;
    for update in [
        UsageUpdate(schema::UsageUpdate::new().used(700_u64)),
        TerminalOutputChunk(schema::TerminalOutputChunk::new("term", "c3RhbGU=")),
        ToolCallUpdate(
            schema::ToolCallUpdate::new("tool")
                .content(vec![
                    schema::Terminal::new("term").into(),
                    schema::Diff::patch(
                        "patch",
                        vec![schema::DiffChange::move_file("/before", "/after")],
                    )
                    .into(),
                ])
                .status(schema::ToolCallStatus::Completed),
        ),
        TerminalUpdate(
            schema::TerminalUpdate::new("term").output(schema::TerminalOutput::new("4g==")),
        ),
        TerminalOutputChunk(schema::TerminalOutputChunk::new("term", "gqw=")),
        TerminalUpdate(
            schema::TerminalUpdate::new("term")
                .exit_status(schema::TerminalExitStatus::new().exit_code(0_i64)),
        ),
    ] {
        output.update(None, update).await.unwrap();
    }
    assert_eq!(
        pipeline.checkpoint().await.metrics.usage,
        TokenUsage::default()
    );
    output
        .update(
            None,
            StateUpdate(schema::StateUpdate::Idle(
                schema::IdleStateUpdate::new().usage(
                    schema::Usage::new(11, 7, 4)
                        .thought_tokens(1_u64)
                        .cached_read_tokens(0_u64),
                ),
            )),
        )
        .await
        .unwrap();
    output.finish(AgentMessageStatus::Completed).await.unwrap();
    let checkpoint = pipeline.checkpoint().await;
    assert_eq!(checkpoint.metrics.tool_calls, 1);
    assert_eq!(checkpoint.metrics.tool_successes, 1);
    assert_eq!(
        checkpoint.metrics.usage,
        TokenUsage {
            input_tokens: 7,
            output_tokens: 4,
            total_tokens: 11,
            reasoning_tokens: Some(1),
            cache_read_input_tokens: Some(0),
            cache_creation_input_tokens: None,
        }
    );
    let AgentMessageBlockContent::ToolResult(result) = &checkpoint.messages[0].blocks[1].content
    else {
        panic!("missing Tool output");
    };
    assert!(
        matches!(&result.content[0], TalosContentItem::BashOutput { stdout, exit_code: Some(0), truncated:false, .. } if stdout == "€")
    );
    assert!(
        matches!(&result.content[1], TalosContentItem::Diff { files } if files[0].path == "/after" && files[0].old_path.as_deref() == Some("/before"))
    );
    assert_eq!(
        result.content[2],
        TalosContentItem::Text {
            text: "patch".into()
        }
    );
}

#[test]
fn session_work_keeps_final_output_and_rechecks_item_capabilities_across_turns() {
    use schema::SessionUpdate::*;
    use talos_types::{AgentWorkKind as Kind, TalosToolTaskStatus as Status};
    let mut work = crate::work::Work::default();
    let background = vec![
        schema::BackgroundWork::Terminal(schema::BackgroundTerminal::new("id")),
        schema::BackgroundWork::ToolCall(schema::BackgroundToolCall::new("id")),
        schema::BackgroundWork::Subagent(schema::BackgroundSubagent::new("child")),
    ];
    assert!(!work.observe(&TerminalUpdate(
        schema::TerminalUpdate::new("id").capabilities(
            schema::TerminalCapabilities::new().cancel(schema::TerminalCancelCapabilities::new())
        )
    )));
    assert!(!work.observe(&StateUpdate(schema::StateUpdate::Idle(
        schema::IdleStateUpdate::new().background(background.clone())
    ))));
    assert!(work.has_active());
    let idle = StateUpdate(schema::StateUpdate::Idle(schema::IdleStateUpdate::new()));
    assert!(work.observe(&idle));
    assert!(work.has_active());
    work.permission();
    assert!(!work.observe(&idle));
    assert!(work.items().is_err());
    assert!(work.observe(&StateUpdate(schema::StateUpdate::Idle(
        schema::IdleStateUpdate::new().background(background.clone())
    ))));
    assert!(work.observe(&ToolCallUpdate(
        schema::ToolCallUpdate::new("id").capabilities(
            schema::ToolCallCapabilities::new().cancel(schema::ToolCallCancelCapabilities::new())
        )
    )));
    assert!(work.observe(&SubagentUpdate(
        schema::SubagentUpdate::new("child").capabilities(
            schema::SubagentSessionCapabilities::new()
                .cancel(schema::SessionCancelCapabilities::new())
        )
    )));
    assert!(
        work.observe(&TerminalOutputChunk(schema::TerminalOutputChunk::new(
            "id", "YQ=="
        )))
    );
    let items = work.items().unwrap();
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|item| item.cancellable));
    assert!(!work.observe(&StateUpdate(schema::StateUpdate::Running(
        schema::RunningStateUpdate::new().background(background)
    ))));
    assert!(work.observe(&TerminalUpdate(
        schema::TerminalUpdate::new("id").capabilities(MaybeUndefined::Null)
    )));
    assert!(work.observe(&SubagentUpdate(
        schema::SubagentUpdate::new("child")
            .capabilities(schema::SubagentSessionCapabilities::new())
    )));
    assert!(work.observe(&ToolCallUpdate(
        schema::ToolCallUpdate::new("id").status(schema::ToolCallStatus::Completed)
    )));
    assert!(work.items().unwrap().iter().all(|item| !item.cancellable));
    assert!(!work.observe(&StateUpdate(schema::StateUpdate::Running(
        schema::RunningStateUpdate::new().background(Vec::new())
    ))));
    assert!(!work.has_active());
    assert!(work.observe(&TerminalUpdate(
        schema::TerminalUpdate::new("id")
            .exit_status(schema::TerminalExitStatus::new().exit_code(1_i64))
    )));
    let items = work.items().unwrap();
    let term = items
        .iter()
        .find(|item| item.kind == Kind::Terminal)
        .unwrap();
    assert_eq!(term.status, Some(Status::Failed));
    assert!(matches!(&term.output[0], TalosContentItem::BashOutput {stdout, ..} if stdout == "a"));
    assert!(!work.observe(&ToolCallUpdate(schema::ToolCallUpdate::new("fresh"))));
}

#[tokio::test]
async fn usage_update_applies_patch_clear_zero_size_and_saturation_semantics() {
    use schema::SessionUpdate::*;

    // 1. Patch `used` (leaving `size` unchanged) and emit context even without `idle.usage`.
    let (pipeline, events, _receiver) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session", "turn-1"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = TurnOutput::new(events);
    output
        .update(
            None,
            UsageUpdate(schema::UsageUpdate::new().used(400_u64).size(1_000_u64)),
        )
        .await
        .unwrap();
    output
        .update(None, UsageUpdate(schema::UsageUpdate::new().used(650_u64)))
        .await
        .unwrap();
    output
        .update(
            None,
            StateUpdate(schema::StateUpdate::Idle(schema::IdleStateUpdate::new())),
        )
        .await
        .unwrap();
    let context = pipeline.checkpoint().await.metrics.context.unwrap();
    assert_eq!(context.used_tokens, 650);
    assert_eq!(context.context_window_tokens, 1_000);
    assert_eq!(context.effective_prompt_budget_tokens, 1_000);

    // 2. Clearing `used` via Null omits context.
    let (pipeline, events, _receiver) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session", "turn-2"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = TurnOutput::new(events);
    output
        .update(
            None,
            UsageUpdate(schema::UsageUpdate::new().used(400_u64).size(1_000_u64)),
        )
        .await
        .unwrap();
    output
        .update(
            None,
            UsageUpdate(schema::UsageUpdate::new().used(MaybeUndefined::Null)),
        )
        .await
        .unwrap();
    output
        .update(
            None,
            StateUpdate(schema::StateUpdate::Idle(schema::IdleStateUpdate::new())),
        )
        .await
        .unwrap();
    assert_eq!(pipeline.checkpoint().await.metrics.context, None);

    // 3. `size == 0` omits context.
    let (pipeline, events, _receiver) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session", "turn-3"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = TurnOutput::new(events);
    output
        .update(
            None,
            UsageUpdate(schema::UsageUpdate::new().used(10_u64).size(0_u64)),
        )
        .await
        .unwrap();
    output
        .update(
            None,
            StateUpdate(schema::StateUpdate::Idle(schema::IdleStateUpdate::new())),
        )
        .await
        .unwrap();
    assert_eq!(pipeline.checkpoint().await.metrics.context, None);

    // 4. Values exceeding u32::MAX saturate cleanly.
    let (pipeline, events, _receiver) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session", "turn-4"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = TurnOutput::new(events);
    output
        .update(
            None,
            UsageUpdate(
                schema::UsageUpdate::new()
                    .used(u64::from(u32::MAX) + 10)
                    .size(u64::from(u32::MAX) + 20),
            ),
        )
        .await
        .unwrap();
    output
        .update(
            None,
            StateUpdate(schema::StateUpdate::Idle(schema::IdleStateUpdate::new())),
        )
        .await
        .unwrap();
    let saturated = pipeline.checkpoint().await.metrics.context.unwrap();
    assert_eq!(saturated.used_tokens, u32::MAX);
    assert_eq!(saturated.context_window_tokens, u32::MAX);
}

#[tokio::test]
async fn compaction_updates_and_summary_chunks_map_to_canonical_lifecycle() {
    use schema::SessionUpdate::*;
    use talos_types::{ContextCompactionOutcome, ContextCompactionStage, ContextCompactionTrigger};

    let identity = AgentTurnRef::new("session", "turn");
    let (pipeline, events, mut receiver) = AgentEventPipeline::fresh(identity.clone());
    let admission = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = TurnOutput::new(events);

    for update in [
        CompactionUpdate(
            schema::CompactionUpdate::new("cmp-1").status(schema::CompactionStatus::InProgress),
        ),
        CompactionSummaryChunk(schema::CompactionSummaryChunk::new(
            "cmp-1",
            schema::ContentBlock::from("Part 1 "),
        )),
        CompactionSummaryChunk(schema::CompactionSummaryChunk::new(
            "cmp-1",
            schema::ContentBlock::from("Part 2"),
        )),
        CompactionUpdate(
            schema::CompactionUpdate::new("cmp-1").status(schema::CompactionStatus::Completed),
        ),
        CompactionUpdate(
            schema::CompactionUpdate::new("cmp-2")
                .status(schema::CompactionStatus::Failed)
                .error("window full"),
        ),
        AgentMessageChunk(schema::ContentChunk::new(
            schema::ContentBlock::from("After compaction"),
            "msg-1",
        )),
    ] {
        output.update(None, update).await.unwrap();
    }
    output
        .update(
            None,
            StateUpdate(schema::StateUpdate::Idle(schema::IdleStateUpdate::new())),
        )
        .await
        .unwrap();
    output.finish(AgentMessageStatus::Completed).await.unwrap();

    let checkpoint = pipeline.checkpoint().await;
    assert_eq!(checkpoint.messages.len(), 3);
    let AgentMessageBlockContent::ContextCompaction(cmp1) =
        &checkpoint.messages[0].blocks[0].content
    else {
        panic!("expected first block to be ContextCompaction");
    };
    assert_eq!(cmp1.trigger, ContextCompactionTrigger::ThresholdExceeded);
    assert_eq!(cmp1.stage, ContextCompactionStage::Completed);
    assert_eq!(cmp1.outcome, Some(ContextCompactionOutcome::Applied));
    assert_eq!(cmp1.message.as_deref(), Some("Part 1 Part 2"));
    assert_eq!(checkpoint.messages[0].status, AgentMessageStatus::Completed);

    let AgentMessageBlockContent::ContextCompaction(cmp2) =
        &checkpoint.messages[1].blocks[0].content
    else {
        panic!("expected second block to be ContextCompaction");
    };
    assert_eq!(cmp2.trigger, ContextCompactionTrigger::ThresholdExceeded);
    assert_eq!(cmp2.stage, ContextCompactionStage::Failed);
    assert_eq!(
        cmp2.outcome,
        Some(ContextCompactionOutcome::FailedProviderError)
    );
    assert_eq!(cmp2.message.as_deref(), Some("window full"));
    assert_eq!(checkpoint.messages[1].status, AgentMessageStatus::Failed);

    let mut replay = AgentEventReducer::new(identity);
    replay.apply(admission).unwrap();
    while let Ok(event) = receiver.try_recv() {
        replay.apply(event).unwrap();
    }
    assert_eq!(replay.checkpoint(), checkpoint);
}

#[tokio::test]
async fn turn_error_filters_untrusted_tool_fields_redacts_sdk_error_and_preserves_cancellation() {
    use agent_client_protocol::{Error as AcpError, ErrorCode as AcpCode};
    const SECRET: &str = "SECRET_MARKER";

    let (_identity, _pipeline, mut output, _admission, _receiver) = started_output().await;
    output
        .update(
            None,
            schema::SessionUpdate::ToolCallUpdate(
                schema::ToolCallUpdate::new(SECRET)
                    .kind(schema::ToolKind::Unknown(SECRET.into()))
                    .status(schema::ToolCallStatus::Other(SECRET.into()))
                    .title(SECRET)
                    .raw_input(serde_json::json!({"secret": SECRET})),
            ),
        )
        .await
        .unwrap();

    for (acp_code, expected_code, expected_msg, expect_diag) in [
        (
            AcpCode::INTERNAL_ERROR,
            ErrorCode::ProviderUnavailable,
            "ACP Agent operation failed",
            true,
        ),
        (
            AcpCode::AUTH_REQUIRED,
            ErrorCode::Unauthenticated,
            "ACP Agent authentication required",
            true,
        ),
        (
            AcpCode::REQUEST_CANCELLED,
            ErrorCode::Cancelled,
            "ACP Agent operation was cancelled",
            false,
        ),
    ] {
        let sdk = crate::sdk_error(
            AcpError::new(acp_code, SECRET).data(serde_json::json!({"dump": SECRET})),
        );
        let orig_bt = sdk.backtrace() as *const _;
        let orig_loc = sdk.location();
        let err = output.turn_error(sdk);
        assert!(std::ptr::eq(err.backtrace(), orig_bt));
        assert_eq!(err.location(), orig_loc);
        assert_eq!(
            err.to_api_error(),
            talos_error::ApiError::with_message(expected_code, expected_msg)
        );
        let diag = err.diagnostic_message();
        let source = std::error::Error::source(&err)
            .expect("typed SDK error source")
            .to_string();
        assert_eq!(diag.contains("tool_call_count=1"), expect_diag);
        assert_eq!(diag.contains("last_tool_call=message_id="), expect_diag);
        assert_eq!(diag.contains("kind=None status=None"), expect_diag);
        assert!(!diag.contains(SECRET));
        assert!(!source.contains(SECRET));
        assert!(!err.to_api_error().message.contains(SECRET));
    }

    let cancelled = output.turn_error(TalosError::new(ErrorCode::Cancelled, "cancelled"));
    assert!(cancelled.is_code(ErrorCode::Cancelled));
    assert_eq!(cancelled.diagnostic_message(), "cancelled");

    for (schema_code, expected_code, expected_msg, expect_diag) in [
        (
            schema::ErrorCode::AuthRequired,
            ErrorCode::Unauthenticated,
            "ACP Agent authentication required",
            true,
        ),
        (
            schema::ErrorCode::RequestCancelled,
            ErrorCode::Cancelled,
            "ACP Agent operation was cancelled",
            false,
        ),
    ] {
        let stop = schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
            schema::IdleStateUpdate::new().stop_reason(schema::StopReason::Error(
                schema::ErrorStopReason::new().error(
                    schema::Error::new(schema_code.into(), SECRET)
                        .data(serde_json::json!({"d": SECRET})),
                ),
            )),
        ));
        let raw = output.update(None, stop).await.unwrap_err();
        let err = output.turn_error(raw);
        assert_eq!(
            err.to_api_error(),
            talos_error::ApiError::with_message(expected_code, expected_msg)
        );
        let diag = err.diagnostic_message();
        let source = std::error::Error::source(&err).unwrap().to_string();
        assert_eq!(diag.contains("tool_call_count=1"), expect_diag);
        assert!(!diag.contains(SECRET) && !source.contains(SECRET));
    }
}

#[test]
fn writer_conflict_requires_matching_codex_resume_metadata() {
    use agent_client_protocol::{Error, ErrorCode as Code};
    use serde_json::json;
    use talos_types::AgentProviderKind::{Codex, Kernel};

    let data = json!({"reason":"thread_active_writer","threadId":"private-id"});
    let invalid = Code::INVALID_REQUEST;
    let sdk = |code, data| {
        crate::sdk_error(Error::new(code, "thread_active_writer SECRET_MARKER").data(data))
    };
    for (kind, thread, code, payload) in [
        (Kernel, "private-id", invalid, data.clone()),
        (Codex, "other", invalid, data.clone()),
        (Codex, "private-id", Code::INVALID_PARAMS, data.clone()),
        (Codex, "private-id", invalid, json!(null)),
        (
            Codex,
            "private-id",
            invalid,
            json!({"threadId":"private-id"}),
        ),
        (
            Codex,
            "private-id",
            invalid,
            json!({"reason":"thread_active_writer"}),
        ),
        (
            Codex,
            "private-id",
            invalid,
            json!({"reason":"other","threadId":"private-id"}),
        ),
        (
            Codex,
            "",
            invalid,
            json!({"reason":"thread_active_writer","threadId":""}),
        ),
    ] {
        let error = turn_setup_error(resume_error(kind, thread, sdk(code, payload)));
        let public = error.to_api_error();
        assert_eq!(public.code, ErrorCode::InvalidRequest);
        assert_eq!(public.message, "ACP Agent operation failed");
        assert_eq!(public.localization, None);
        assert!(!error.diagnostic_message().contains("SECRET_MARKER"));
    }
    // The same payload outside resume must still take the generic path.
    assert_eq!(
        turn_setup_error(sdk(invalid, data)).error_code(),
        ErrorCode::InvalidRequest
    );
}
