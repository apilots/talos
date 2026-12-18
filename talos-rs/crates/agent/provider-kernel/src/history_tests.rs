use super::*;
use talos_agent::SessionHistoryReadTurn;
use talos_agent_api::{
    AgentMessageBlock, AgentMessageBlockStatus, AgentMessageStatus, AgentRunMetrics,
    AgentRunOutput, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
};

#[test]
fn oldest_projection_advances_only_the_retained_message_prefix() {
    let messages = (0..3)
        .map(|index| AgentMessage {
            message_id: format!("message-{index}"),
            turn_id: "turn".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            created_at: 1,
            completed_at: Some(1),
            blocks: vec![AgentMessageBlock {
                block_id: format!("block-{index}"),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                    text: format!("fact-{index}"),
                }),
                started_at: 1,
                completed_at: Some(1),
            }],
        })
        .collect::<Vec<_>>();
    let window = SessionHistoryReadTurn {
        message_event_sequences: messages
            .iter()
            .enumerate()
            .map(|(index, message)| (message.message_id.clone(), index as i64 + 2))
            .collect(),
        read_after_event_seq: 0,
        covered_until_event_seq: 5,
        delivery_input: None,
        turn: SessionHistoryTurn {
            identity: AgentTurnRef::new("session", "turn"),
            automation_input: None,
            delivery_input: None,
            preceding_notices: Vec::new(),
            notices: vec![],
            completed_at: 1,
            completed_event_seq: 5,
            result: AgentRunResult::Completed(AgentRunOutput {
                messages,
                metrics: AgentRunMetrics::default(),
                completion: AgentTurnCompleted {
                    stop_reason: AgentStopReason::EndTurn,
                },
            }),
        },
    };
    let config = SessionPromptContextConfig {
        source_message_limit: None,
        compact_cursor: None,
        recent_window: SessionPromptRecentWindow::OldestUncovered,
        recent_messages_limit: 1,
        recent_tool_results_limit: 0,
        recent_tool_exchanges_limit: 0,
        tool_output_max_chars: 100,
        tool_exchange_max_chars: 100,
        include_summary: false,
        summary_recent_count: 0,
        summary_max_chars: 0,
        exclude_delivery_inputs: false,
    };
    let context = build_context(std::slice::from_ref(&window), &config);
    assert_eq!(
        (
            context.prompt.recent_messages[0].header.id.as_str(),
            context.source_turns[0].completed_event_seq
        ),
        ("message-0", 2)
    );
    let complete = build_context(
        &[window],
        &SessionPromptContextConfig {
            source_message_limit: None,
            recent_messages_limit: 3,
            ..config
        },
    );
    assert_eq!(complete.source_turns[0].completed_event_seq, 5);
}

#[test]
fn exclude_delivery_inputs_omits_delivery_from_memory_window_only() {
    let user_msg = AgentMessage {
        message_id: "msg-user".into(),
        turn_id: "turn-user".into(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        created_at: 1,
        completed_at: Some(1),
        blocks: vec![AgentMessageBlock {
            block_id: "b-user".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "ordinary user message".into(),
            }),
            started_at: 1,
            completed_at: Some(1),
        }],
    };
    let delivery_msg = AgentMessage {
        message_id: "delivery-1".into(),
        turn_id: "turn-delivery".into(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        created_at: 2,
        completed_at: Some(2),
        blocks: vec![AgentMessageBlock {
            block_id: "b-deliv".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "delivered secret".into(),
            }),
            started_at: 2,
            completed_at: Some(2),
        }],
    };
    let windows = vec![
        SessionHistoryReadTurn {
            message_event_sequences: vec![("delivery-1".into(), 2)],
            read_after_event_seq: 0,
            covered_until_event_seq: 5,
            delivery_input: Some("delivery-1".into()),
            turn: SessionHistoryTurn {
                identity: AgentTurnRef::new("session", "turn-delivery"),
                automation_input: None,
                delivery_input: None,
                preceding_notices: Vec::new(),
                notices: Vec::new(),
                completed_at: 2,
                completed_event_seq: 5,
                result: AgentRunResult::Completed(AgentRunOutput {
                    messages: vec![delivery_msg],
                    metrics: AgentRunMetrics::default(),
                    completion: AgentTurnCompleted {
                        stop_reason: AgentStopReason::EndTurn,
                    },
                }),
            },
        },
        SessionHistoryReadTurn {
            message_event_sequences: vec![("msg-user".into(), 7)],
            read_after_event_seq: 5,
            covered_until_event_seq: 10,
            delivery_input: None,
            turn: SessionHistoryTurn {
                identity: AgentTurnRef::new("session", "turn-user"),
                automation_input: None,
                delivery_input: None,
                preceding_notices: Vec::new(),
                notices: Vec::new(),
                completed_at: 3,
                completed_event_seq: 10,
                result: AgentRunResult::Completed(AgentRunOutput {
                    messages: vec![user_msg],
                    metrics: AgentRunMetrics::default(),
                    completion: AgentTurnCompleted {
                        stop_reason: AgentStopReason::EndTurn,
                    },
                }),
            },
        },
    ];
    let base_config = SessionPromptContextConfig {
        source_message_limit: None,
        compact_cursor: None,
        recent_window: SessionPromptRecentWindow::Latest,
        recent_messages_limit: 10,
        recent_tool_results_limit: 0,
        recent_tool_exchanges_limit: 0,
        tool_output_max_chars: 100,
        tool_exchange_max_chars: 100,
        include_summary: false,
        summary_recent_count: 0,
        summary_max_chars: 0,
        exclude_delivery_inputs: false,
    };

    // Normal Turn prompt sees both delivered and user messages.
    let prompt_ctx = build_context(&windows, &base_config);
    assert_eq!(prompt_ctx.prompt.recent_messages.len(), 2);
    assert!(!prompt_ctx.source_turns[0].omitted);
    assert!(prompt_ctx.source_turns[0].delivery_attributed);
    assert!(!prompt_ctx.source_turns[1].delivery_attributed);

    // Dream Memory window omits delivery content while tracking coverage.
    let dream_ctx = build_context(
        &windows,
        &SessionPromptContextConfig {
            recent_window: SessionPromptRecentWindow::OldestUncovered,
            exclude_delivery_inputs: true,
            ..base_config
        },
    );
    assert_eq!(dream_ctx.prompt.recent_messages.len(), 1);
    assert_eq!(
        dream_ctx.prompt.recent_messages[0].text,
        "ordinary user message"
    );
    assert!(dream_ctx.source_turns[0].omitted);
    assert!(dream_ctx.source_turns[0].delivery_attributed);
    assert_eq!(dream_ctx.source_turns[0].completed_event_seq, 5);
    assert!(!dream_ctx.source_turns[1].omitted);
    assert_eq!(dream_ctx.source_turns[1].completed_event_seq, 10);
}

#[test]
fn oldest_projection_retains_delivery_signal_when_earlier_turn_truncates_before_delivery_tool_output(
) {
    let user_msg_0 = AgentMessage {
        message_id: "msg-user-0".into(),
        turn_id: "turn-user".into(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        created_at: 1,
        completed_at: Some(1),
        blocks: vec![AgentMessageBlock {
            block_id: "b-user-0".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "ordinary message 0".into(),
            }),
            started_at: 1,
            completed_at: Some(1),
        }],
    };
    let user_msg_1 = AgentMessage {
        message_id: "msg-user-1".into(),
        turn_id: "turn-user".into(),
        role: AgentMessageRole::Agent,
        status: AgentMessageStatus::Completed,
        created_at: 2,
        completed_at: Some(2),
        blocks: vec![AgentMessageBlock {
            block_id: "b-user-1".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::AssistantText(talos_agent_api::AgentAssistantText {
                text: "ordinary message 1".into(),
                phase: AgentAssistantTextPhase::FinalAnswer,
            }),
            started_at: 2,
            completed_at: Some(2),
        }],
    };
    let delivery_msg = AgentMessage {
        message_id: "delivery-msg".into(),
        turn_id: "turn-delivery".into(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        created_at: 3,
        completed_at: Some(3),
        blocks: vec![AgentMessageBlock {
            block_id: "b-deliv-msg".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "delivered body".into(),
            }),
            started_at: 3,
            completed_at: Some(3),
        }],
    };
    let delivery_tool_msg = AgentMessage {
        message_id: "delivery-tool".into(),
        turn_id: "turn-delivery".into(),
        role: AgentMessageRole::Tool,
        status: AgentMessageStatus::Completed,
        created_at: 4,
        completed_at: Some(4),
        blocks: vec![AgentMessageBlock {
            block_id: "b-deliv-tool".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::ToolResult(talos_agent_api::AgentToolResult {
                metrics: None,
                call_id: "call-deliv".into(),
                tool_name: "read_file".into(),
                content: vec![TalosContentItem::Text {
                    text: "delivered tool output".into(),
                }],
                is_error: false,
            }),
            started_at: 4,
            completed_at: Some(4),
        }],
    };
    let windows = vec![
        SessionHistoryReadTurn {
            message_event_sequences: vec![("msg-user-0".into(), 4), ("msg-user-1".into(), 8)],
            read_after_event_seq: 0,
            covered_until_event_seq: 10,
            delivery_input: None,
            turn: SessionHistoryTurn {
                identity: AgentTurnRef::new("session", "turn-user"),
                automation_input: None,
                delivery_input: None,
                preceding_notices: Vec::new(),
                notices: Vec::new(),
                completed_at: 2,
                completed_event_seq: 10,
                result: AgentRunResult::Completed(AgentRunOutput {
                    messages: vec![user_msg_0, user_msg_1],
                    metrics: AgentRunMetrics::default(),
                    completion: AgentTurnCompleted {
                        stop_reason: AgentStopReason::EndTurn,
                    },
                }),
            },
        },
        SessionHistoryReadTurn {
            message_event_sequences: vec![
                ("delivery-msg".into(), 12),
                ("delivery-tool".into(), 15),
            ],
            read_after_event_seq: 0,
            covered_until_event_seq: 20,
            delivery_input: Some("delivery-msg".into()),
            turn: SessionHistoryTurn {
                identity: AgentTurnRef::new("session", "turn-delivery"),
                automation_input: None,
                delivery_input: None,
                preceding_notices: Vec::new(),
                notices: Vec::new(),
                completed_at: 4,
                completed_event_seq: 20,
                result: AgentRunResult::Completed(AgentRunOutput {
                    messages: vec![delivery_msg, delivery_tool_msg],
                    metrics: AgentRunMetrics::default(),
                    completion: AgentTurnCompleted {
                        stop_reason: AgentStopReason::EndTurn,
                    },
                }),
            },
        },
    ];
    let config = SessionPromptContextConfig {
        source_message_limit: None,
        compact_cursor: None,
        recent_window: SessionPromptRecentWindow::OldestUncovered,
        recent_messages_limit: 1,
        recent_tool_results_limit: 5,
        recent_tool_exchanges_limit: 0,
        tool_output_max_chars: 100,
        tool_exchange_max_chars: 100,
        include_summary: false,
        summary_recent_count: 0,
        summary_max_chars: 0,
        exclude_delivery_inputs: false,
    };

    let compaction_ctx = build_context(&windows, &config);
    assert_eq!(compaction_ctx.prompt.recent_messages.len(), 1);
    assert_eq!(
        compaction_ctx.prompt.recent_messages[0].header.turn_id,
        "turn-user"
    );
    assert_eq!(compaction_ctx.prompt.recent_tool_results.len(), 1);
    assert_eq!(
        compaction_ctx.prompt.recent_tool_results[0].header.turn_id,
        "turn-delivery"
    );
    assert_eq!(compaction_ctx.source_turns.len(), 2);
    assert_eq!(compaction_ctx.source_turns[0].completed_event_seq, 4);
    assert!(!compaction_ctx.source_turns[0].delivery_attributed);
    assert_eq!(compaction_ctx.source_turns[1].turn_id, "turn-delivery");
    assert_eq!(compaction_ctx.source_turns[1].completed_event_seq, 0);
    assert!(compaction_ctx.source_turns[1].delivery_attributed);

    let dream_ctx = build_context(
        &windows,
        &SessionPromptContextConfig {
            exclude_delivery_inputs: true,
            ..config
        },
    );
    assert!(dream_ctx.prompt.recent_tool_results.is_empty());
    assert_eq!(dream_ctx.source_turns.len(), 1);
    assert_eq!(dream_ctx.source_turns[0].turn_id, "turn-user");
    assert_eq!(dream_ctx.source_turns[0].completed_event_seq, 4);
}
