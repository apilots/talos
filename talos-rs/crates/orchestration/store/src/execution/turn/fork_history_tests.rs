use super::*;
use agent_protocol::{AgentEventReducer, AgentExecutionSettlement};
use talos_agent_api::{
    AgentAssistantText, AgentEventPayload, AgentMessageBlock, AgentMessageStarted, AgentToolCall,
    AgentToolResult, AgentTurnCompleted, AgentTurnStarted, AgentUserInput,
};

use talos_types::TalosContentItem;

use crate::execution::test_fixtures::{command, event, session};

fn user_message() -> AgentMessage {
    agent_protocol::completed_agent_user_input(
        "turn",
        "user",
        AgentUserInput {
            content: vec![AgentUserContent::Text {
                text: "question".into(),
            }],
        },
        1,
    )
    .unwrap()
}

fn block(content: AgentMessageBlockContent) -> AgentMessageBlock {
    AgentMessageBlock {
        block_id: "block".into(),
        status: AgentMessageBlockStatus::Completed,
        content,
        started_at: 1,
        completed_at: Some(1),
    }
}

fn assistant(id: &str, content: AgentMessageBlockContent) -> AgentMessage {
    AgentMessage {
        message_id: id.into(),
        turn_id: "turn".into(),
        role: AgentMessageRole::Agent,
        status: AgentMessageStatus::Completed,
        blocks: vec![block(content)],
        created_at: 1,
        completed_at: Some(1),
    }
}

#[test]
fn public_projection_stops_before_open_or_unmatched_tool_groups() {
    let user = user_message();
    let call = assistant(
        "call",
        AgentMessageBlockContent::ToolCall(AgentToolCall {
            call_id: "call-id".into(),
            name: "read".into(),
            arguments: AgentToolCallArguments::Complete {
                value: serde_json::json!({"path":"src/lib.rs"}).into(),
            },
            progress: vec![],
        }),
    );
    let mut result = assistant(
        "result",
        AgentMessageBlockContent::ToolResult(AgentToolResult {
            call_id: "call-id".into(),
            tool_name: "read".into(),
            content: vec![TalosContentItem::Text {
                text: "x".repeat(MAX_FORK_BYTES),
            }],
            is_error: false,
            metrics: None,
        }),
    );
    result.role = AgentMessageRole::Tool;
    assert_eq!(
        safe_groups(vec![user.clone(), call.clone()]),
        vec![vec![user.clone()]]
    );
    let history = vec![user.clone(), call.clone(), result.clone()];
    let raw_size = encode(&history).unwrap().len();
    assert!(raw_size > MAX_FORK_BYTES && raw_size <= MAX_TURN_READ_BYTES);
    let (groups, bytes) =
        take_recent_groups(safe_groups(history), MAX_FORK_MESSAGES, MAX_FORK_BYTES).unwrap();
    assert!(bytes < MAX_FORK_BYTES);
    let mut streaming = call.clone();
    streaming.status = AgentMessageStatus::InProgress;
    streaming.completed_at = None;
    let mut paragraph = block(AgentMessageBlockContent::AssistantText(
        AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "unfinished".into(),
        },
    ));
    paragraph.status = AgentMessageBlockStatus::Running;
    streaming.blocks.push(paragraph);
    let active = safe_groups(vec![streaming, result.clone()]);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0][0].blocks, groups[1][0].blocks);
    assert_eq!(active[0][1], groups[1][1]);

    let mut failed_call = call;
    failed_call.blocks[0].status = AgentMessageBlockStatus::Failed;
    result.status = AgentMessageStatus::Failed;
    result.blocks[0].status = AgentMessageBlockStatus::Failed;
    let AgentMessageBlockContent::ToolResult(error) = &mut result.blocks[0].content else {
        unreachable!()
    };
    error.is_error = true;
    let recovered = safe_groups(vec![failed_call, result, user.clone()]);
    assert_eq!(recovered.len(), 2);
    assert_eq!(recovered[1], vec![user.clone()]);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0], vec![user.clone()]);
    let AgentMessageBlockContent::ToolCall(call) = &groups[1][0].blocks[0].content else {
        unreachable!()
    };
    assert_eq!(
        call.arguments,
        AgentToolCallArguments::Complete {
            value: serde_json::json!({}).into()
        }
    );
    let AgentMessageBlockContent::ToolResult(result) = &groups[1][1].blocks[0].content else {
        unreachable!()
    };
    assert!(result.content.is_empty());
    assert!(!result.is_error);
    let mut partial = assistant(
        "partial",
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "streaming".into(),
        }),
    );
    partial.status = AgentMessageStatus::InProgress;
    assert_eq!(safe_groups(vec![user.clone(), partial]), vec![vec![user]]);
}

#[test]
fn private_blocks_and_unshareable_tool_pairs_are_excluded() {
    let mut private = assistant(
        "reasoning",
        AgentMessageBlockContent::Reasoning(talos_agent_api::AgentReasoning {
            text: "private".into(),
        }),
    );
    private
        .blocks
        .push(block(AgentMessageBlockContent::AssistantText(
            AgentAssistantText {
                phase: AgentAssistantTextPhase::Commentary,
                text: "public".into(),
            },
        )));
    let groups = safe_groups(vec![private]);
    assert_eq!(groups[0][0].blocks.len(), 1);
    let sensitive = assistant(
        "call",
        AgentMessageBlockContent::ToolCall(AgentToolCall {
            call_id: "call-id".into(),
            name: "read".into(),
            arguments: AgentToolCallArguments::Streaming {
                json_fragment: "{".into(),
            },
            progress: vec![],
        }),
    );
    assert!(safe_groups(vec![sensitive.clone()]).is_empty());
    let mut result = assistant(
        "result",
        AgentMessageBlockContent::ToolResult(AgentToolResult {
            call_id: "call-id".into(),
            tool_name: "read".into(),
            content: vec![],
            is_error: false,
            metrics: None,
        }),
    );
    result.role = AgentMessageRole::Tool;
    let user = user_message();
    assert_eq!(
        safe_groups(vec![sensitive, result, user.clone()]),
        vec![vec![user]]
    );
}

async fn start_with_user(store: &SqliteExecutionStore) -> AgentEventReducer {
    let scope = session();
    let mut reducer = AgentEventReducer::new(AgentTurnRef::new("session", "turn"));
    let started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    reducer.apply(started.clone()).unwrap();
    store
        .admit(&scope, &command(), vec![started], &reducer.checkpoint())
        .await
        .unwrap();
    let user = user_message();
    let mut started_user = user.clone();
    started_user.status = AgentMessageStatus::InProgress;
    started_user.completed_at = None;
    started_user.blocks.clear();
    let mut events = vec![event(
        2,
        AgentEventPayload::MessageStarted(AgentMessageStarted {
            message: started_user,
        }),
    )];
    for block in &user.blocks {
        let mut started_block = block.clone();
        started_block.status = AgentMessageBlockStatus::Running;
        started_block.completed_at = None;
        events.push(event(
            events.len() as u64 + 2,
            AgentEventPayload::MessageBlockStarted(talos_agent_api::AgentMessageBlockStarted {
                message_id: user.message_id.clone(),
                block: started_block,
            }),
        ));
        events.push(event(
            events.len() as u64 + 2,
            AgentEventPayload::MessageBlockCompleted(talos_agent_api::AgentMessageBlockCompleted {
                message_id: user.message_id.clone(),
                block: block.clone(),
            }),
        ));
    }
    events.push(event(
        events.len() as u64 + 2,
        AgentEventPayload::MessageCompleted(user),
    ));
    for event in &events {
        reducer.apply(event.clone()).unwrap();
    }
    store
        .append(&scope, events, &reducer.checkpoint(), None)
        .await
        .unwrap();
    reducer
}

#[tokio::test]
async fn active_capture_excludes_partial_output_and_falls_back_when_empty() {
    let directory = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    let mut reducer = start_with_user(&store).await;
    let mut partial = assistant(
        "partial",
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::FinalAnswer,
            text: "unfinished".into(),
        }),
    );
    partial.status = AgentMessageStatus::InProgress;
    partial.completed_at = None;
    partial.blocks.clear();
    let started = event(
        reducer.next_sequence(),
        AgentEventPayload::MessageStarted(AgentMessageStarted { message: partial }),
    );
    reducer.apply(started.clone()).unwrap();
    store
        .append(&session(), vec![started], &reducer.checkpoint(), None)
        .await
        .unwrap();
    let context = store.capture_fork_context(&session()).await.unwrap();
    assert_eq!(context.source.turn_id, "turn");
    assert_eq!(context.last_sequence, 5);
    assert_eq!(context.messages, vec![user_message()]);
    // A committed log that disappears must fail capture.
    crate::execution::test_fixtures::truncate_event_log(&store, "session").await;
    assert!(store.capture_fork_context(&session()).await.is_err());
}

#[tokio::test]
async fn empty_active_turn_uses_previous_terminal_boundary() {
    let directory = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    let mut reducer = start_with_user(&store).await;
    let finished = event(
        reducer.next_sequence(),
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    reducer.apply(finished.clone()).unwrap();
    store
        .append(
            &session(),
            vec![finished],
            &reducer.checkpoint(),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    let mut next = command();
    let agent_protocol::AgentExecutionCommand::Input { params } = &mut next else {
        unreachable!()
    };
    params.identity.turn_id = "next".into();
    params.input.turn_id = "next".into();
    params.input.message_id = "next-user".into();
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity.turn_id = "next".into();
    let mut next_reducer = AgentEventReducer::new(started.identity.clone());
    next_reducer.apply(started.clone()).unwrap();
    store
        .admit(&session(), &next, vec![started], &next_reducer.checkpoint())
        .await
        .unwrap();
    let context = store.capture_fork_context(&session()).await.unwrap();
    assert_eq!(context.source.turn_id, "turn");
    assert_eq!(context.messages, vec![user_message()]);
}

#[test]
fn attachment_reference_has_no_source_file_id() {
    let message = agent_protocol::completed_agent_user_input(
        "turn",
        "attachment",
        AgentUserInput {
            content: vec![AgentUserContent::File {
                file_id: "private-file-id".into(),
            }],
        },
        1,
    )
    .unwrap();
    let groups = safe_groups(vec![message]);
    let AgentMessageBlockContent::UserContent(AgentUserContent::File { file_id }) =
        &groups[0][0].blocks[0].content
    else {
        unreachable!()
    };
    assert!(file_id.is_empty());
}
