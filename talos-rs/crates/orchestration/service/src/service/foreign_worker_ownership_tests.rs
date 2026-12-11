//! A foreign owner protects both unread Worker events and already-projected settlements.
use super::*;
use agent_protocol::AgentSessionEventCursor;
use talos_agent::{SessionLease, SessionOwner, SessionScanScope};
use talos_error::SessionOwnerKind;

const A: &str = "session-a";

// Leave the first terminal projected but unbilled, and the second only in the journal.
async fn backlog(fixture: &Fixture) -> AgentSessionEventCursor {
    let first = fixture.finished_source(A).await;
    fixture.project(&first).await;
    let projected = fixture
        .product
        .worker_event_cursor(A)
        .await
        .unwrap()
        .unwrap();
    fixture
        .finished_turn(A, "second-turn", "second-input")
        .await;
    projected
}

async fn assert_backlog_untouched(fixture: &Fixture, projected: &AgentSessionEventCursor) {
    assert_eq!(
        fixture
            .product
            .worker_event_cursor(A)
            .await
            .unwrap()
            .as_ref(),
        Some(projected)
    );
    let pending = fixture.product.pending_worker_settlements(A).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(&pending[0].cursor, projected);
    assert_eq!(fixture.usage(A).await, (0, 0));
}

fn hold_a(service: &TalosService, locks: &std::path::Path) -> SessionLease {
    let tui = SessionOwner::new(locks, SessionOwnerKind::Tui, SessionScanScope::Selected);
    tui.select_for_scan(A);
    service.set_session_owner(SessionOwner::new(
        locks,
        SessionOwnerKind::Desktop,
        SessionScanScope::All,
    ));
    tui.pin(A).unwrap()
}

#[tokio::test]
async fn foreign_timeline_recovery_and_subscription_replay_only_projected_events() {
    let fixture = Fixture::new(coordinator()).await;
    let projected = backlog(&fixture).await;
    let locks = tempfile::tempdir().unwrap();
    let _foreign = hold_a(&fixture.service, locks.path());

    let history = fixture
        .service
        .recover_timeline(
            &fixture.actor,
            talos_types::RecoverTimelineRequest {
                session_id: A.into(),
                after_event_id: None,
                replay_limit: Some(64),
            },
        )
        .await
        .unwrap();
    assert!(history.replay.events.iter().any(|row| matches!(&row.event,
        talos_agent_api::TimelineEventPayload::Agent(event) if matches!(event.payload, CanonicalAgentEventPayload::TurnCompleted(_))
    )));
    assert!(!history.replay.events.iter().any(|row| matches!(&row.event,
        talos_agent_api::TimelineEventPayload::Agent(event) if event.identity.turn_id == "second-turn"
    )));
    assert_backlog_untouched(&fixture, &projected).await;

    let subscription = fixture
        .service
        .open_timeline_subscription(
            &fixture.actor,
            talos_types::SubscribeTimelineRequest {
                session_id: A.into(),
                turn_id: None,
                since_event_id: None,
                replay_limit: Some(64),
                close_when_idle: None,
                close_on_terminal: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(subscription.replay, history.replay);
    assert_backlog_untouched(&fixture, &projected).await;
}
