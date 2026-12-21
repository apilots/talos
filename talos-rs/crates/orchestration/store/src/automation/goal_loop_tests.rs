use super::*;
use crate::session::{DatabaseSessionStore, SessionStore};

#[tokio::test]
async fn wake_hints_are_node_scoped_and_only_wake_sleeping_workers() {
    let (storage, session, store) = managed_session().await;
    assert!(store
        .replace_wake_hint("other", Some(("old", 12)))
        .await
        .is_err());
    store
        .replace_wake_hint(&session.execution_node_id, Some(("old", 12)))
        .await
        .unwrap();
    assert!(store
        .replace_wake_hint(&session.execution_node_id, Some(("missing", 9)))
        .await
        .is_err());
    assert!(store.due_sessions(11).await.unwrap().is_empty());
    assert_eq!(store.due_sessions(12).await.unwrap(), vec!["old"]);
    store
        .replace_wake_hint(&session.execution_node_id, Some(("old", 20)))
        .await
        .unwrap();
    assert!(store.due_sessions(12).await.unwrap().is_empty());
    assert_eq!(store.due_sessions(20).await.unwrap(), vec!["old"]);
    storage
        .execute("UPDATE managed_workers SET desired='manual_stop'", &[])
        .await
        .unwrap();
    assert!(store.due_sessions(20).await.unwrap().is_empty());
    store
        .replace_wake_hint(&session.execution_node_id, None)
        .await
        .unwrap();
    storage
        .execute("UPDATE managed_workers SET desired='idle_sleep'", &[])
        .await
        .unwrap();
    assert!(store.due_sessions(20).await.unwrap().is_empty());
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
