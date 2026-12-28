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

#[tokio::test]
async fn primary_file_ids_only_include_direct_attachments_and_explicit_replies() {
    use talos_agent_api::{AgentTurnRef, PrimaryTurnOutcomeKind as Kind, PrimaryTurnOutcomeNotice};
    use talos_types::{AgentUserContent, AgentUserInput, SessionKind};
    let directory = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    sqlx::query("INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('g1','alice','session')")
        .execute(&store.pool).await.unwrap();
    let scope = AgentSessionContext {
        session_kind: SessionKind::Primary,
        bound_agent_id: Some("g1".into()),
        ..session()
    };
    let input = agent_protocol::completed_agent_user_input(
        "turn",
        "message",
        AgentUserInput {
            content: vec![
                AgentUserContent::File {
                    file_id: "sent".into(),
                },
                AgentUserContent::Text {
                    text: r#"{"fileId":"scratch"}"#.into(),
                },
            ],
        },
        1,
    )
    .unwrap();
    let run = crate::execution::test_fixtures::run_command(&scope, None, input.clone());
    store
        .admit(
            &scope,
            &run,
            vec![
                event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {})),
                event(2, AgentEventPayload::MessageCompleted(input.clone())),
            ],
            &checkpoint(2),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET settings='{}' WHERE session_key='session'")
        .execute(&store.pool)
        .await
        .unwrap();
    for (kind, id) in [(Kind::Activity, "private"), (Kind::Reply, "shared")] {
        let notice = TimelineSystemNotice::primary_outcome(
            AgentTurnRef::new("session", "turn"),
            2,
            PrimaryTurnOutcomeNotice {
                kind,
                request_id: Some("turn".into()),
                agent_ids: vec![],
                file_ids: Some(vec![id.into(), id.into()]),
                text: Some("Result".into()),
                error: None,
            },
        );
        store
            .append_notice(&scope, 0, notice, Some(id.into()))
            .await
            .unwrap();
    }
    assert_eq!(
        store.primary_file_ids(&scope).await.unwrap(),
        std::collections::BTreeSet::from(["sent".to_owned(), "shared".to_owned()])
    );
    for filter in [None, Some("session")] {
        assert_eq!(
            store
                .attachment_file_ids("alice", filter, true)
                .await
                .unwrap(),
            ["sent".to_owned()].into()
        );
    }
    sqlx::query("UPDATE sessions SET read_only=1 WHERE session_key='session'")
        .execute(&store.pool)
        .await
        .unwrap();
    assert_eq!(
        store
            .attachment_file_ids("alice", None, false)
            .await
            .unwrap(),
        ["sent".to_owned()].into()
    );
    assert!(store
        .attachment_file_ids("alice", None, true)
        .await
        .unwrap()
        .is_empty());
    sqlx::query("UPDATE sessions SET read_only=0 WHERE session_key='session'")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE turn_admissions SET request_json=json_set(request_json,'$.params.agent_origin',json('{}'))")
        .execute(&store.pool).await.unwrap();
    assert_eq!(
        store.primary_file_ids(&scope).await.unwrap(),
        std::collections::BTreeSet::from(["shared".to_owned()])
    );

    // A successor inherits only the same public subset, even before its first reply.
    sqlx::query("INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('next','alice','successor')")
        .execute(&store.pool).await.unwrap();
    let next = AgentSessionContext {
        session_id: "successor".into(),
        bound_agent_id: Some("next".into()),
        ..scope
    };
    let mut start = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    start.identity.session_id.clone_from(&next.session_id);
    let run = crate::execution::test_fixtures::run_command(&next, None, input);
    store
        .admit(&next, &run, vec![start], &checkpoint(1))
        .await
        .unwrap();
    assert!(store.primary_file_ids(&next).await.unwrap().is_empty());
    sqlx::query("UPDATE agents SET retired=1,merged_into_agent_id='next' WHERE agent_id='g1'")
        .execute(&store.pool)
        .await
        .unwrap();
    assert_eq!(
        store.primary_file_ids(&next).await.unwrap(),
        std::collections::BTreeSet::from(["shared".to_owned()])
    );
}
