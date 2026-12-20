use super::test_fixtures::{checkpoint, command, event, session};
use super::*;
use agent_protocol::{AgentExecutionSettlement, SessionTimelineRequest, TimelineImport};
use talos_agent_api::{AgentEventPayload, AgentTurnStarted, TimelineSystemNotice};

async fn fixture() -> (tempfile::TempDir, WorkerExecutionStore) {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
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
        agent_id: "agent".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn timeline_positions_are_owned_and_independent_of_journal_offsets() {
    let (_directory, store) = fixture().await;
    let page = store.session_timeline("alice", request()).await.unwrap();
    assert_eq!(page.positions.len(), 1);
    let first = &page.positions[0];
    assert_ne!(Some(first.event_seq), first.worker_offset);
    assert_eq!(first.sequence, Some(1));
    assert!(!first.terminal);
    let mut active = request();
    active.active = true;
    assert!(store
        .session_timeline("alice", active)
        .await
        .unwrap()
        .active_json
        .is_some());
    assert!(store.session_timeline("bob", request()).await.is_err());
    let mut wrong = request();
    wrong.agent_id = "other".into();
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
async fn timeline_import_replays_exact_mapping_and_rejects_mismatch() {
    let (_directory, store) = fixture().await;
    let original = store
        .session_timeline("alice", request())
        .await
        .unwrap()
        .positions
        .remove(0);
    let row = TimelineImport {
        event_seq: 42,
        persisted_at: 123,
        worker_offset: original.worker_offset,
        sequence: original.sequence,
        turn_id: original.turn_id.clone(),
        ..Default::default()
    };
    let mut import = request();
    import.imports.push(row.clone());
    store
        .session_timeline("alice", import.clone())
        .await
        .unwrap();
    store
        .session_timeline("alice", import.clone())
        .await
        .unwrap();
    let page = store.session_timeline("alice", request()).await.unwrap();
    assert_eq!(page.positions[0].event_seq, 42);
    import.imports[0].turn_id = "other".into();
    assert!(store.session_timeline("alice", import).await.is_err());
    let mut wrong = request();
    wrong.imports.push(TimelineImport {
        event_seq: 43,
        ..row
    });
    assert!(store.session_timeline("alice", wrong).await.is_err());
    assert_eq!(
        store
            .session_timeline("alice", request())
            .await
            .unwrap()
            .positions[0]
            .event_seq,
        42
    );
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
