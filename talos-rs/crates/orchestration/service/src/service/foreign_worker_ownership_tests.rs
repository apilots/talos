//! A foreign owner protects both unread Worker events and already-projected settlements.
use super::*;
use agent_protocol::AgentSessionEventCursor;
use talos_error::SessionOwnerKind;
use talos_run_control::{SessionLease, SessionOwner};

const A: &str = "session-a";

// Leave the first terminal delivered and the second unread; both are billed locally.
async fn backlog(fixture: &Fixture) -> AgentSessionEventCursor {
    let first = fixture.finished_source(A).await;
    fixture.project(&first).await;
    let projected = fixture
        .service
        .events
        .event_service()
        .delivery_cursor(A)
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
            .service
            .events
            .event_service()
            .delivery_cursor(A)
            .await
            .unwrap()
            .as_ref(),
        Some(projected)
    );
    let pending = fixture
        .service
        .events
        .event_service()
        .pending_worker_settlements(A)
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(&pending[0].cursor, projected);
    assert_eq!(fixture.usage(A).await, (2, 10));
}

fn hold_a(service: &TalosService, locks: &std::path::Path) -> SessionLease {
    let tui = SessionOwner::new(locks, SessionOwnerKind::Tui);
    service.set_session_owner(SessionOwner::new(locks, SessionOwnerKind::Desktop));
    tui.pin(A).unwrap()
}

#[tokio::test]
async fn foreign_timeline_reads_replay_worker_facts_without_advancing_delivery() {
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
    let completed = history
        .replay
        .events
        .iter()
        .filter_map(|row| row.event.agent_event())
        .filter(|event| event.payload.is_terminal())
        .collect::<Vec<_>>();
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[1].identity.turn_id, "second-turn");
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
