use super::*;
use crate::execution::test_fixtures::{checkpoint, command, event, session};
use agent_protocol::{AgentExecutionSettlement, SessionTimelineRequest};
use talos_agent_api::{AgentEventPayload, AgentTurnStarted, TimelineSystemNotice};

async fn fixture() -> (tempfile::TempDir, SqliteExecutionStore) {
    let directory = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    store
        .admit(
            &session(),
            &command(),
            vec![event(
                1,
                AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            )],
            &checkpoint(1),
        )
        .await
        .unwrap();
    (directory, store)
}

fn request() -> SessionTimelineRequest {
    SessionTimelineRequest {
        session_id: "session".into(),
        provider_kind: session().provider_kind,
        bound_agent_id: session().bound_agent_id,
        ..Default::default()
    }
}

#[tokio::test]
async fn timeline_positions_are_owned_and_independent_of_journal_offsets() {
    let (_directory, store) = fixture().await;
    let page = store.session_timeline("alice", request()).await.unwrap();
    assert_eq!(page.positions.len(), 1);
    let first = &page.positions[0];
    assert_ne!(Some(first.event_seq), first.execution_event_offset);
    assert_eq!(first.sequence, Some(1));
    assert!(!first.terminal);
    let mut active = request();
    active.active = true;
    for cancelled in [false, true] {
        let page = store
            .session_timeline("alice", active.clone())
            .await
            .unwrap();
        let snapshot: talos_agent_api::TimelineActiveTurn =
            decode(&page.active_json.unwrap()).unwrap();
        assert_eq!(snapshot.cancellation_requested, cancelled);
        if !cancelled {
            store
                .request_cancellation(&snapshot.identity)
                .await
                .unwrap();
        }
    }
    assert!(store.session_timeline("bob", request()).await.is_err());
    let mut wrong = request();
    wrong.bound_agent_id = Some("other".into());
    assert!(store.session_timeline("alice", wrong).await.is_err());
    let mut wrong = request();
    wrong.generation = 1;
    assert!(store.session_timeline("alice", wrong).await.is_err());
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
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    let mut terminal = request();
    terminal.terminals_only = true;
    let page = store.session_timeline("alice", terminal).await.unwrap();
    assert_eq!(page.positions.len(), 1);
    assert!(page.positions[0].terminal);
}

#[tokio::test]
async fn timeline_public_positions_survive_reopening_the_execution_journal() {
    let (directory, store) = fixture().await;
    let original = store.session_timeline("alice", request()).await.unwrap();
    assert_eq!(original.positions.len(), 1);
    drop(store);
    let reopened = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    let page = reopened.session_timeline("alice", request()).await.unwrap();
    assert_eq!(page.positions, original.positions);
    assert!(reopened.session_timeline("bob", request()).await.is_err());
}

#[tokio::test]
async fn timeline_notice_is_deduplicated_and_cleared_with_generation() {
    let (_directory, store) = fixture().await;
    let notice = TimelineSystemNotice {
        identity: talos_agent_api::AgentTurnRef::new("session", "turn"),
        occurred_at: 1,
        notice: talos_agent_api::AgentSystemNotice {
            level: talos_types::TalosTimelineNoticeLevel::Warning,
            content: talos_agent_api::SystemNoticeContent::Text("notice".into()),
        },
    };
    let mut publish = request();
    publish.notice_json = Some(serde_json::to_string(&notice).unwrap());
    publish.notice_key = Some("notice-1".into());
    let first = store
        .session_timeline("alice", publish.clone())
        .await
        .unwrap();
    let replay = store.session_timeline("alice", publish).await.unwrap();
    assert!(first.inserted);
    assert!(!replay.inserted);
    assert_eq!(first.positions[0].event_seq, replay.positions[0].event_seq);
    let mut notices = request();
    notices.notices_only = true;
    assert_eq!(
        store
            .session_timeline("alice", notices)
            .await
            .unwrap()
            .positions
            .len(),
        1
    );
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
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    store.clear(&session(), 0).await.unwrap();
    assert!(store.session_timeline("alice", request()).await.is_err());
    let mut next = request();
    next.generation = 1;
    assert!(store
        .session_timeline("alice", next)
        .await
        .unwrap()
        .positions
        .is_empty());
}
