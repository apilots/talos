use super::*;
use crate::turns::history::tests::completed_message_events;
use serde_json::json;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentReasoning,
};
use talos_types::{AgentUserContent, SessionToolReadResult, SessionToolReadRole};

pub(super) async fn finish_turn(
    store: &SqliteExecutionStore,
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
async fn read_pages_newest_first_with_a_frozen_history_and_rechecks_each_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let (store, registry) = setup(&dir.path().join("execution.sqlite")).await;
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
        .with_provider_kind(talos_types::AgentProviderKind::Kernel)
        .with_bound_agent_id("agent-1");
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
    assert_eq!(first.data[0].role, SessionToolReadRole::Agent);
    assert_eq!(first.data[0].text, "answer 50");
    assert_eq!(first.data[0].message_id, "first-50");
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
    // A fresh read sees the newly completed Turn first and can cross into
    // the preceding Turn. Resuming the old cursor must exclude the new Turn.
    let fresh = read(json!({"action":"read","sessionId":"target","limit":3}))
        .await
        .unwrap();
    assert_eq!(
        fresh
            .data
            .iter()
            .map(|item| item.message_id.as_str())
            .collect::<Vec<_>>(),
        ["later-0", "first-50", "first-49"]
    );
    let mut next = Some(saved.clone());
    let before = store
        .primary_session_history_state("target", "alice")
        .await
        .unwrap();
    let mut ids = Vec::new();
    let mut pages = 0;
    let mut saw_hidden_window = false;
    while let Some(cursor) = next {
        pages += 1;
        assert!(pages <= 19);
        let page = read(json!({"action":"read","sessionId":"target","cursor":cursor,"limit":4}))
            .await
            .unwrap();
        assert!(page.data.len() <= 4);
        if page.data.is_empty() {
            saw_hidden_window = true;
            assert!(page.next_cursor.is_some());
            assert_ne!(page.next_cursor.as_ref(), Some(&cursor));
        }
        for item in page.data {
            assert_eq!(item.turn, AgentTurnRef::new("target", "first"));
            if item.message_id == "first-0" {
                assert_eq!(item.role, SessionToolReadRole::User);
                assert_eq!(item.text, "question");
                assert!(!item.truncated);
                ids.push(item.message_id);
                continue;
            }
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
    assert!(saw_hidden_window);
    assert_eq!(
        ids,
        (32..50)
            .rev()
            .chain([0])
            .map(|i| format!("first-{i}"))
            .collect::<Vec<_>>()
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

#[tokio::test]
async fn read_resumes_at_the_first_older_turn_outside_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let (store, registry) = setup(&dir.path().join("execution.sqlite")).await;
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
    for index in 0..18 {
        let turn = format!("turn-{index}");
        seed_run(
            &store,
            &target,
            &turn,
            None,
            SessionTreeIdentity::Primary,
            index + 1,
        )
        .await;
        finish_turn(&store, &target, &turn, 1).await;
    }
    let ctx = caller_context(&registry, "source", "alice", "live");
    let read = |args| invoke_session::<SessionToolReadResult>(&registry, ctx.clone(), args);
    let first = read(json!({"action":"read","sessionId":"target"}))
        .await
        .unwrap();
    let second =
        read(json!({"action":"read","sessionId":"target","cursor":first.next_cursor.unwrap()}))
            .await
            .unwrap();
    assert!(second.next_cursor.is_none());
    let turns: Vec<_> = first
        .data
        .into_iter()
        .chain(second.data)
        .map(|item| item.turn.turn_id)
        .collect();
    assert_eq!(
        turns,
        (0..18)
            .rev()
            .map(|i| format!("turn-{i}"))
            .collect::<Vec<_>>()
    );
}
