use super::WorkerExecutionStore;
use crate::execution::test_fixtures::{checkpoint, command, event, session};
use agent_protocol::SessionDisplayRequest;
use talos_agent_api::{AgentEventPayload, AgentTurnStarted};

fn request() -> SessionDisplayRequest {
    SessionDisplayRequest {
        session_id: "session".into(),
        agent_id: "agent".into(),
        generation: Some(0),
        initial_title: "Initial title".into(),

        pinned: None,
        settings: None,
        expected_settings: None,
        initial_statistics: None,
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
    assert_eq!(initial.title, "Initial title");
    assert!(initial.has_active_turn);
    assert_eq!(store.active_session_ids().await.unwrap(), ["session"]);
    assert!(!initial.pinned);
    let mut pin = request();
    pin.pinned = Some(true);
    let pinned = store.session_display("alice", pin).await.unwrap();
    assert!(pinned.pinned);
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    let mut stale_initial = request();
    stale_initial.initial_title = "Old title".into();
    let display = reopened
        .session_display("alice", stale_initial)
        .await
        .unwrap();
    assert_eq!(display.title, "Initial title");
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
    stale.generation = Some(1);
    assert!(reopened.session_display("alice", stale).await.is_err());
}

#[tokio::test]
async fn settings_creation_and_compare_exchange_survive_reopen() {
    use agent_protocol::SessionSettings;
    use talos_error::ErrorCode;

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
    let original = SessionSettings {
        current_directory: Some("/workspace/original".into()),
        ..Default::default()
    };
    let updated = SessionSettings {
        current_directory: Some("/workspace/updated".into()),
        ..Default::default()
    };
    let mut initial = request();
    initial.settings = Some(original.clone());
    assert_eq!(
        store
            .session_display("alice", initial.clone())
            .await
            .unwrap()
            .settings,
        Some(original.clone())
    );
    let mut edit = request();
    edit.settings = Some(updated.clone());
    edit.expected_settings = Some(original.clone());
    assert_eq!(
        store
            .session_display("alice", edit.clone())
            .await
            .unwrap()
            .settings,
        Some(updated.clone())
    );
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    assert_eq!(
        reopened
            .session_display("alice", initial)
            .await
            .unwrap()
            .settings,
        Some(updated.clone())
    );
    assert_eq!(
        reopened
            .session_display("alice", edit)
            .await
            .unwrap()
            .settings,
        Some(updated.clone())
    );
    let mut stale = request();
    stale.expected_settings = Some(original);
    stale.settings = Some(SessionSettings {
        current_directory: Some("/workspace/stale".into()),
        ..Default::default()
    });
    assert!(reopened
        .session_display("alice", stale)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert_eq!(
        reopened
            .session_display("alice", request())
            .await
            .unwrap()
            .settings,
        Some(updated)
    );
}

#[tokio::test]
async fn malformed_persisted_settings_fail_instead_of_returning_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    store.session_display("alice", request()).await.unwrap();
    sqlx::query("UPDATE session_display SET settings=x'ff'")
        .execute(&store.pool)
        .await
        .unwrap();
    let error = store.session_display("alice", request()).await.unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::InternalError));
}

#[tokio::test]
async fn display_mutation_waits_for_the_writer_before_reading_generation() {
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
    let mut writer = store.pool.begin().await.unwrap();
    sqlx::query("UPDATE execution_sessions SET generation=generation WHERE session_id='session'")
        .execute(&mut *writer)
        .await
        .unwrap();
    let pending = store.session_display("alice", request());
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut pending)
            .await
            .is_err(),
        "a mutating display must wait for the writer instead of upgrading a stale read snapshot"
    );
    let mut read = request();
    read.initial_title.clear();
    let display = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        store.session_display("alice", read),
    )
    .await
    .expect("pure display reads must not acquire the writer")
    .unwrap();
    assert!(display.has_active_turn);
    writer.commit().await.unwrap();
    assert_eq!(pending.await.unwrap().title, "Initial title");
}
