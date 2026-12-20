use super::test_fixtures::{checkpoint, command, event, session};
use super::WorkerExecutionStore;
use agent_protocol::SessionDisplayRequest;
use talos_agent_api::{AgentEventPayload, AgentTurnStarted};

fn request() -> SessionDisplayRequest {
    SessionDisplayRequest {
        session_id: "session".into(),
        agent_id: "agent".into(),
        generation: 0,
        legacy_title: "Legacy title".into(),
        legacy_pinned: false,
        pinned: None,
    }
}

#[tokio::test]
async fn display_preserves_title_and_pin_across_reopen_and_rejects_stale_scope() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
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
    let initial = store.session_display("alice", request()).await.unwrap();
    assert_eq!(initial.title, "Legacy title");
    assert!(!initial.pinned);
    let mut pin = request();
    pin.pinned = Some(true);
    let pinned = store.session_display("alice", pin).await.unwrap();
    assert!(pinned.pinned);
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    let mut stale_legacy = request();
    stale_legacy.legacy_title = "Old title".into();
    let display = reopened
        .session_display("alice", stale_legacy)
        .await
        .unwrap();
    assert_eq!(display.title, "Legacy title");
    assert!(display.pinned);
    let mut unpin = request();
    unpin.pinned = Some(false);
    assert!(
        !reopened
            .session_display("alice", unpin)
            .await
            .unwrap()
            .pinned
    );
    assert!(reopened.session_display("bob", request()).await.is_err());
    let mut stale = request();
    stale.generation = 1;
    assert!(reopened.session_display("alice", stale).await.is_err());
}
