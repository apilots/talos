use super::*;
use crate::session::{DatabaseSessionStore, SessionStore};

#[tokio::test]
async fn legacy_automation_handoff_is_owner_scoped_and_wake_is_independent() {
    let (storage, session, store) = managed_session().await;
    assert_eq!(
        store
            .list_binding(&session.user_id, "unrelated", None)
            .await
            .unwrap(),
        None
    );
    let bindings = vec![store
        .list_binding(&session.user_id, &session.execution_node_id, None)
        .await
        .unwrap()
        .unwrap()];
    assert_eq!(bindings, vec!["old"]);
    store
        .validate_bindings(&session.user_id, &session.execution_node_id, &bindings)
        .await
        .unwrap();
    assert!(store
        .validate_bindings("other", &session.execution_node_id, &bindings)
        .await
        .is_err());
    assert!(store
        .validate_bindings(&session.user_id, "other", &bindings)
        .await
        .is_err());
    let task = SessionLoop {
        id: "loop".into(),
        session_id: "old".into(),
        prompt: "Review".into(),
        schedule: talos_types::LoopSchedule::FixedInterval { minutes: 5 },
        config_revision: 8,
        status: talos_types::LoopStatus::Active,
        stop_reason: None,
        reason: None,
        next_due_at: Some(12345),
        latest_turn_id: None,
        created_at: 1,
        updated_at: 2,
    };
    assert!(store
        .legacy_session(&session.user_id, "old")
        .await
        .unwrap()
        .is_none());
    store.create_loop(&task).await.unwrap();
    storage
        .execute(
            "UPDATE sessions SET execution_architecture='legacy_read_only' WHERE session_key='old'",
            &[],
        )
        .await
        .unwrap();
    assert!(store
        .legacy_session(&session.user_id, "old")
        .await
        .unwrap()
        .is_none());
    assert!(store
        .pending_imports(&session.user_id, &session.execution_node_id)
        .await
        .unwrap()
        .is_empty());
    assert!(store.due_sessions(0).await.unwrap().is_empty());
    storage
        .execute(
            "UPDATE sessions SET execution_architecture='worker' WHERE session_key='old'",
            &[],
        )
        .await
        .unwrap();
    assert!(store
        .legacy_session("other", "old")
        .await
        .unwrap()
        .is_none());
    assert!(store.acknowledge_import("other", "old").await.is_err());
    assert_eq!(
        store
            .pending_imports(&session.user_id, &session.execution_node_id)
            .await
            .unwrap(),
        vec!["old"]
    );
    assert!(store
        .pending_imports(&session.user_id, "unrelated")
        .await
        .unwrap()
        .is_empty());
    let exported = store
        .legacy_session(&session.user_id, "old")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exported.loops[0].definition, task);
    assert!(store.due_sessions(12344).await.unwrap().is_empty());
    assert_eq!(
        store.due_sessions(12345).await.unwrap(),
        vec![("old".into(), true)]
    );
    storage
        .execute("UPDATE managed_workers SET desired='running'", &[])
        .await
        .unwrap();
    assert_eq!(
        store.due_sessions(0).await.unwrap(),
        vec![("old".into(), true)]
    );
    storage
        .execute("UPDATE managed_workers SET desired='manual_stop'", &[])
        .await
        .unwrap();
    assert!(store.due_sessions(12345).await.unwrap().is_empty());
    storage
        .execute("UPDATE managed_workers SET desired='idle_sleep'", &[])
        .await
        .unwrap();
    storage
        .execute("UPDATE session_loops SET next_due_at=NULL", &[])
        .await
        .unwrap();
    assert!(store.due_sessions(12345).await.unwrap().is_empty());
    store
        .replace_wake_hint(&session.execution_node_id, Some(("old", 12)))
        .await
        .unwrap();
    store
        .acknowledge_import(&session.user_id, "old")
        .await
        .unwrap();
    assert!(store
        .pending_imports(&session.user_id, &session.execution_node_id)
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .legacy_session(&session.user_id, "old")
        .await
        .unwrap()
        .is_none());
    assert!(store.due_sessions(11).await.unwrap().is_empty());
    assert_eq!(
        store.due_sessions(12).await.unwrap(),
        vec![("old".into(), false)]
    );
    assert!(store
        .replace_wake_hint(&session.execution_node_id, Some(("unknown", 13)))
        .await
        .is_err());
    assert_eq!(store.due_sessions(12).await.unwrap().len(), 1);
    storage
        .execute("UPDATE managed_workers SET desired='manual_stop'", &[])
        .await
        .unwrap();
    assert!(store.due_sessions(12).await.unwrap().is_empty());
    storage
        .execute("UPDATE managed_workers SET desired='idle_sleep'", &[])
        .await
        .unwrap();
    store
        .replace_wake_hint(&session.execution_node_id, None)
        .await
        .unwrap();
    assert!(store.due_sessions(12).await.unwrap().is_empty());
}

async fn managed_session() -> (
    Arc<talos_storage::SqliteStorage>,
    crate::session::SessionRecord,
    DatabaseAutomationStore,
) {
    let storage = Arc::new(crate::sqlite_helpers::in_memory_sqlite().await.unwrap());
    let sessions = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    let mut session = crate::test_support::test_session_record("old");
    session.execution_node_id = "node-a".into();
    storage.execute("INSERT INTO agent_nodes(node_id,owner_user_id,display_name,mode,created_at,updated_at) VALUES('node-a',?,'Talo','remote',1,1)",&[&session.user_id]).await.unwrap();
    storage.execute("INSERT INTO managed_workers(instance_id,owner_user_id,node_id,short_id,image,revision,generation,desired,step,home_ready,last_activity_at,operation_at)
         VALUES('i',?,'node-a','12345678','test',1,1,'idle_sleep','stable',1,1,1)",&[&session.user_id]).await.unwrap();
    sessions.insert_session_record(&session).await.unwrap();
    let store = DatabaseAutomationStore::new(storage.clone());
    (storage, session, store)
}

#[tokio::test]
async fn legacy_goal_wake_waits_for_initial_delay_only_before_first_turn() {
    let (storage, _, store) = managed_session().await;
    storage.execute("INSERT INTO session_goals(id, session_id, objective, objective_revision, status, created_at, updated_at)
        VALUES('g','old','review',1,'active',100,100)",&[]).await.unwrap();
    let first = 100 + talos_types::AUTOMATION_INITIAL_DELAY_SECONDS;
    assert!(store.due_sessions(first - 1).await.unwrap().is_empty());
    assert_eq!(
        store.due_sessions(first).await.unwrap(),
        vec![("old".into(), true)]
    );
    storage
        .execute("UPDATE session_goals SET latest_turn_id='previous'", &[])
        .await
        .unwrap();
    assert_eq!(
        store.due_sessions(first - 1).await.unwrap(),
        vec![("old".into(), true)]
    );
    storage
        .execute("UPDATE managed_workers SET desired='manual_stop'", &[])
        .await
        .unwrap();
    assert!(store.due_sessions(first).await.unwrap().is_empty());
}
