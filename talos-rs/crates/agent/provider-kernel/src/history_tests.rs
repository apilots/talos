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
        turn: SessionHistoryTurn {
            pending_steering: None,
            session_inputs: None,
            identity: AgentTurnRef::new("session", "turn"),
            automation_input: None,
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
fn prompt_summary_projection_shares_budget_between_working_memory_and_body() {
    let summary = talos_agent_kernel::KernelSessionSummary {
        version: 2,
        header: talos_agent_kernel::KernelArtifactHeader {
            id: "summary-budget".to_string(),
            session_id: "session-1".to_string(),
            turn_id: None,
            timestamp: chrono::Utc::now(),
        },
        covers_until_seq: 12,
        source_turn_count: 3,
        content: "B".repeat(800),
        working_memory: Some(talos_agent_kernel::KernelWorkingMemory {
            original_request: Some("Keep goal anchored".to_string()),
            done: vec![
                "Completed step 1".to_string(),
                "Completed step 2".to_string(),
            ],
            first_next_action: Some("Run verification".to_string()),
            hard_facts: vec!["Fact 1".to_string(), "Fact 2".to_string()],
            ..Default::default()
        }),
    };

    let budget_chars = 500;
    let projected = project_prompt_summary(summary.clone(), true, budget_chars);
    let wm = projected
        .working_memory
        .as_ref()
        .expect("newest summary should keep fitted working memory");
    let total_chars = wm.render_anchor_block().chars().count() + projected.content.chars().count();
    assert!(
        total_chars <= budget_chars,
        "combined anchor + body ({total_chars}) must fit within summary_max_chars ({budget_chars})"
    );
    assert_eq!(wm.original_request.as_deref(), Some("Keep goal anchored"));
    assert_eq!(wm.first_next_action.as_deref(), Some("Run verification"));

    let older = project_prompt_summary(summary, false, budget_chars);
    assert_eq!(older.working_memory, None);
    assert_eq!(older.content.chars().count(), budget_chars);
}
