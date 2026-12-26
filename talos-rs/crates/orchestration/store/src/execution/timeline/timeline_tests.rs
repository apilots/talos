use super::*;
use crate::execution::test_fixtures::{checkpoint, command, event, session};
use agent_protocol::AgentExecutionSettlement;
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

fn foreign() -> AgentSessionContext {
    let mut scope = session();
    scope.workspace.user_id = "bob".into();
    scope
}

#[tokio::test]
async fn timeline_positions_are_owned_and_independent_of_journal_offsets() {
    let (_directory, store) = fixture().await;
    let page = store
        .timeline_positions(&session(), 0, &PositionQuery::default())
        .await
        .unwrap();
    assert_eq!(page.positions.len(), 1);
    let first = &page.positions[0];
    assert_ne!(Some(first.event_seq), first.execution_event_offset);
    assert_eq!(first.sequence, Some(1));
    assert!(!first.terminal);
    for cancelled in [false, true] {
        let snapshot = store
            .timeline_active_turn(&session(), 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.cancellation_requested, cancelled);
        if !cancelled {
            store
                .request_cancellation(&snapshot.identity)
                .await
                .unwrap();
        }
    }
    assert!(store
        .timeline_positions(&foreign(), 0, &PositionQuery::default())
        .await
        .is_err());
    let mut wrong = session();
    wrong.workspace.workspace_id = "another".into();
    assert!(store
        .timeline_positions(&wrong, 0, &PositionQuery::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    let mut wrong = session();
    wrong.bound_agent_id = Some("other".into());
    assert!(store
        .timeline_positions(&wrong, 0, &PositionQuery::default())
        .await
        .is_err());
    assert!(store
        .timeline_positions(&session(), 1, &PositionQuery::default())
        .await
        .is_err());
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
    let page = store
        .timeline_positions(
            &session(),
            0,
            &PositionQuery {
                filter: PositionFilter::Terminals,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.positions.len(), 1);
    assert!(page.positions[0].terminal);
}

#[tokio::test]
async fn timeline_public_positions_survive_reopening_the_execution_journal() {
    let (directory, store) = fixture().await;
    let original = store
        .timeline_positions(&session(), 0, &PositionQuery::default())
        .await
        .unwrap();
    assert_eq!(original.positions.len(), 1);
    drop(store);
    let reopened = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    let page = reopened
        .timeline_positions(&session(), 0, &PositionQuery::default())
        .await
        .unwrap();
    assert_eq!(page.positions, original.positions);
    assert!(reopened
        .timeline_positions(&foreign(), 0, &PositionQuery::default())
        .await
        .is_err());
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
    let first = store
        .append_notice(&session(), 0, notice.clone(), Some("notice-1".into()))
        .await
        .unwrap();
    let replay = store
        .append_notice(&session(), 0, notice, Some("notice-1".into()))
        .await
        .unwrap();
    assert!(first.1);
    assert!(!replay.1);
    assert_eq!(first.0, replay.0);
    assert_eq!(
        store
            .timeline_positions(
                &session(),
                0,
                &PositionQuery {
                    filter: PositionFilter::Notices(vec![]),
                    ..Default::default()
                }
            )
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
    assert!(store
        .timeline_positions(&session(), 0, &PositionQuery::default())
        .await
        .is_err());
    assert!(store
        .timeline_positions(&session(), 1, &PositionQuery::default())
        .await
        .unwrap()
        .positions
        .is_empty());
}
