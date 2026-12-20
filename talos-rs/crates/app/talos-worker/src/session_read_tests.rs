use super::*;
use crate::execution_history::tests::completed_message_events;
use serde_json::json;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentReasoning,
};
use talos_types::{AgentUserContent, SessionToolReadResult, SessionToolReadRole};

pub(super) async fn finish_turn(
    store: &WorkerExecutionStore,
    target: &AgentSessionContext,
    turn_id: &str,
    count: usize,
) {
    let identity = AgentTurnRef::new(&target.session_id, turn_id);
    let mut events = Vec::new();
    let mut messages = Vec::new();
    for index in 0..count {
        let (role, content) = match index {
            0 => (
                AgentMessageRole::User,
                AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                    text: "question".into(),
                }),
            ),
            1 => (
                AgentMessageRole::Agent,
                AgentMessageBlockContent::AssistantText(AgentAssistantText {
                    phase: AgentAssistantTextPhase::Pending,
                    text: "unpublished".into(),
                }),
            ),
            2..=31 => (
                AgentMessageRole::Agent,
                AgentMessageBlockContent::Reasoning(AgentReasoning {
                    text: "private".into(),
                }),
            ),
            _ => (
                AgentMessageRole::Agent,
                AgentMessageBlockContent::AssistantText(AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: if index == 32 {
                        "漢🙂\\\"\n".repeat(3000)
                    } else {
                        format!("answer {index}")
                    },
                }),
            ),
        };
        let message = AgentMessage {
            message_id: format!("{turn_id}-{index}"),
            turn_id: turn_id.into(),
            role,
            status: AgentMessageStatus::Completed,
            blocks: vec![AgentMessageBlock {
                block_id: format!("block-{index}"),
                status: AgentMessageBlockStatus::Completed,
                content,
                started_at: 1,
                completed_at: Some(1),
            }],
            created_at: 1,
            completed_at: Some(1),
        };
        events.extend(completed_message_events(
            &identity,
            &message,
            events.len() as u64 + 1,
        ));
        messages.push(message);
    }
    let last_sequence = events.len() as u64 + 2;
    events.push(AgentEvent {
        identity,
        sequence: last_sequence,
        occurred_at: 2,
        payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    });
    store
        .append(
            target,
            events,
            &AgentRunCheckpoint {
                last_sequence,
                messages,
                metrics: AgentRunMetrics::default(),
            },
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn read_pages_a_frozen_history_and_rechecks_each_direct_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let (store, registry) = setup(&dir.path().join("worker.sqlite")).await;
    let source = session_ctx("source", "alice", "ws-1");
    let target = session_ctx("target", "alice", "ws-2");
    seed_run(
        &store,
        &source,
        "live",
        None,
        SessionTreeIdentity::Primary,
        1,
    )
    .await;
    seed_run(
        &store,
        &target,
        "first",
        Some("other"),
        SessionTreeIdentity::Primary,
        1,
    )
    .await;
    let config = talos_config::AgentKernelConfig {
        tool_result_max_bytes: 4096,
        ..Default::default()
    };
    let ctx = registry
        .build_context("source", "alice", Some(Arc::new(config)))
        .with_turn_id("live")
        .with_agent_id("agent-1");
    let read = |args| invoke_session::<SessionToolReadResult>(&registry, ctx.clone(), args);
    let before = store
        .primary_session_state("target", "alice")
        .await
        .unwrap();
    let active = read(json!({"action":"read","sessionId":"target"}))
        .await
        .unwrap();
    assert!(active.data.is_empty());
    assert_eq!(
        active.active_turn,
        Some(AgentTurnRef::new("target", "first"))
    );
    assert!(active.next_cursor.is_none());
    assert_eq!(
        store
            .primary_session_state("target", "alice")
            .await
            .unwrap(),
        before
    );
    finish_turn(&store, &target, "first", 51).await;
    let first = read(json!({"action":"read","sessionId":"target","limit":1}))
        .await
        .unwrap();
    assert_eq!(first.data.len(), 1);
    assert_eq!(first.data[0].role, SessionToolReadRole::User);
    assert_eq!(first.data[0].text, "question");
    assert_eq!(first.data[0].message_id, "first-0");
    assert_eq!(first.active_turn, None);
    let saved = first.next_cursor.unwrap();
    for (session, cursor) in [("source", saved.as_str()), ("target", "bad")] {
        assert!(
            read(json!({"action":"read","sessionId":session,"cursor":cursor}))
                .await
                .unwrap_err()
                .is_code(ErrorCode::InvalidCursor)
        );
    }
    seed_run(
        &store,
        &target,
        "later",
        Some("other"),
        SessionTreeIdentity::Primary,
        3,
    )
    .await;
    finish_turn(&store, &target, "later", 1).await;
    // The first window held one user input and 15 hidden messages. All 16
    // creation facts in the second window are hidden. Repeated input is skipped.
    let hidden = read(json!({"action":"read","sessionId":"target","cursor":saved,"limit":4}))
        .await
        .unwrap();
    assert!(hidden.data.is_empty());
    let mut next = hidden.next_cursor;
    assert!(next.is_some());
    assert_ne!(next.as_ref(), Some(&saved));
    let before = store
        .primary_session_history_state("target", "alice")
        .await
        .unwrap();
    let mut ids = Vec::new();
    let mut pages = 0;
    while let Some(cursor) = next {
        pages += 1;
        assert!(pages <= 19);
        let page = read(json!({"action":"read","sessionId":"target","cursor":cursor,"limit":4}))
            .await
            .unwrap();
        assert!(page.data.len() <= 4);
        for item in page.data {
            assert_eq!(item.turn, AgentTurnRef::new("target", "first"));
            assert_eq!(item.role, SessionToolReadRole::Agent);
            if item.message_id == "first-32" {
                assert!(item.truncated);
                assert!(!item.text.is_empty());
                assert!("漢🙂\\\"\n".repeat(3000).starts_with(&item.text));
            } else {
                assert!(!item.truncated);
                assert!(item.text.starts_with("answer "));
            }
            ids.push(item.message_id);
        }
        next = page.next_cursor;
        assert!(ids.len() <= 19);
    }
    assert_eq!(
        ids,
        (32..51).map(|i| format!("first-{i}")).collect::<Vec<_>>()
    );
    let after = store
        .primary_session_history_state("target", "alice")
        .await
        .unwrap();
    assert_eq!(after.completed_until, before.completed_until);
    assert_eq!(after.generation, before.generation);
    assert!(after.active_turn_id.is_none());
    store.clear(&target, 0).await.unwrap();
    assert!(
        read(json!({"action":"read","sessionId":"target","cursor":saved}))
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidCursor)
    );
    assert!(read(json!({"action":"read","sessionId":"target"}))
        .await
        .unwrap()
        .data
        .is_empty());
    store.retire(&target).await.unwrap();
    assert!(
        read(json!({"action":"read","sessionId":"target","cursor":saved}))
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied)
    );
}
