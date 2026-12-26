use crate::test_support::{ProjectTestEvents, TestExecutionEvents};

use talos_agent_api::AgentTurnRef;

use crate::test_support::{admit_empty_user_turn, timeline_fixture};
use crate::timeline::TimelineEventId;

#[tokio::test]
async fn product_notices_share_replay_without_advancing_agent_state() {
    use talos_agent_api::{
        AgentEvent, AgentEventPayload, AgentRunMetrics, AgentSystemNotice, SystemNoticeContent,
        TimelineEventPayload, TimelineSystemNotice,
    };
    let (store, service) = timeline_fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let commit = admit_empty_user_turn(&store, &identity, "message-1").await;
    let notice = crate::test_support::publish_test_notice(
        &store,
        &service,
        TimelineSystemNotice {
            identity: identity.clone(),
            occurred_at: 11,
            notice: AgentSystemNotice {
                level: talos_types::TalosTimelineNoticeLevel::Warning,
                content: SystemNoticeContent::Error(
                    talos_error::TalosError::internal("Usage update failed.").to_api_error(),
                ),
            },
        },
        None,
    )
    .await;
    assert_eq!(
        service.display_active_turn("session-1").await.unwrap(),
        commit.active_turn
    );
    let progress = AgentEvent {
        identity: identity.clone(),
        sequence: commit.events.last().unwrap().event.sequence + 1,
        occurred_at: 12,
        payload: AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
    };
    let committed = store
        .project_test_events(TestExecutionEvents::new(vec![progress.clone()]))
        .await
        .unwrap();
    let after = service
        .list_events_after(
            "session-1",
            Some(&TimelineEventId::from(notice.event_id.clone())),
            1,
        )
        .await
        .unwrap();
    assert_eq!(
        after
            .iter()
            .map(|entry| entry.event.clone())
            .collect::<Vec<_>>(),
        vec![TimelineEventPayload::Agent(progress.clone())]
    );
    assert_eq!(
        service
            .turn_checkpoint(&identity, committed.events.last().unwrap().event_seq)
            .await
            .unwrap()
            .last_sequence,
        progress.sequence
    );
    assert_eq!(
        service
            .turn_notices(&[identity], committed.events.last().unwrap().event_seq)
            .await
            .unwrap(),
        vec![notice]
    );
}

#[tokio::test]
async fn timeline_reads_the_canonical_store_without_a_projection_store() {
    let (store, service) = timeline_fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let commit = admit_empty_user_turn(&store, &identity, "message-1").await;

    let events = service
        .list_events_after("session-1", None, 10)
        .await
        .expect("canonical Timeline should load");

    assert_eq!(events.len(), commit.events.len());
    assert_eq!(events[0].event.agent_event().unwrap().identity, identity);
    assert_eq!(events[0].event.agent_event().unwrap().sequence, 1);
    assert_eq!(
        events[0].event_id,
        TimelineEventId::from_seq(commit.events[0].event_seq).to_string()
    );
}

#[tokio::test]
async fn timeline_rejects_a_cursor_owned_by_another_session() {
    let (store, service) = timeline_fixture().await;
    let first = AgentTurnRef::new("session-1", "turn-1");
    admit_empty_user_turn(&store, &first, "message-1").await;
    let second = AgentTurnRef::new("session-2", "turn-2");
    admit_empty_user_turn(&store, &second, "message-2").await;
    let foreign_cursor = service
        .latest_event_id("session-1")
        .await
        .expect("latest event should load")
        .expect("first Session should have a cursor");

    let error = service
        .list_events_after("session-2", Some(&foreign_cursor), 10)
        .await
        .expect_err("cross-Session cursor must be rejected");

    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidCursor);
}

#[tokio::test]
async fn timeline_cursor_failures_are_classified_before_transport() {
    let (_, service) = timeline_fixture().await;
    for (cursor, code) in [
        ("invalid".to_string(), talos_error::ErrorCode::InvalidCursor),
        (
            TimelineEventId::from_seq(999).to_string(),
            talos_error::ErrorCode::EventCursorExpired,
        ),
    ] {
        let error = service
            .list_events_after("session-1", Some(&TimelineEventId::from(cursor)), 10)
            .await
            .expect_err("invalid or unavailable cursor should fail");
        assert_eq!(error.error_code(), code);
    }
}

#[tokio::test]
async fn only_committed_records_are_published_to_live_subscribers() {
    let (store, service) = timeline_fixture().await;
    let mut live = service.subscribe_live_events();
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let commit = admit_empty_user_turn(&store, &identity, "message-1").await;

    let published = service.publish_committed(commit.events);
    let received = live.recv().await.expect("committed event should publish");

    assert_eq!(received, published[0]);
}

#[tokio::test]
async fn stopped_journal_rejects_new_reads_and_cancels_pending_queries() {
    let (sessions, events) = timeline_fixture().await;
    let journal = sessions.test_journal().await;
    let writer =
        talos_store::test_fixtures::hold_session_writer(&journal.execution, "session-1").await;
    let pending = events.history_generation("session-1");
    tokio::pin!(pending);
    assert!(futures_util::poll!(&mut pending).is_pending());
    events.stopped.cancel();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), pending)
            .await
            .expect("a host stop must interrupt the blocked journal read")
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ServiceUnavailable)
    );
    drop(writer);
    assert!(events
        .latest_event_id("session-1")
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
}
