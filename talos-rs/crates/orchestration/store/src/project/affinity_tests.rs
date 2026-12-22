use super::{ProjectStore, StorageProjectStore};
use crate::test_support::test_session_record;
use crate::{
    migration,
    session::{DatabaseSessionStore, SessionQuery, SessionRecord, SessionStore},
};
use std::{path::Path, sync::Arc};
use talos_storage::SqliteStorage;

#[tokio::test]
async fn project_bindings_and_session_lists_preserve_node_affinity() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    migration::run_migrations(storage.pool(), &migration::test_migrations_dir())
        .await
        .unwrap();
    let store = StorageProjectStore::new(storage.clone()).await.unwrap();
    let first = store
        .create_project_on_node("A", Path::new("/same"), "user-1", "worker-a")
        .await
        .unwrap();
    let second = store
        .create_project_on_node("B", Path::new("/same"), "user-1", "worker-b")
        .await
        .unwrap();
    assert_ne!(first.project_id, second.project_id);
    store
        .reserve_project("new", "user-1", "worker-a")
        .await
        .unwrap();
    assert_eq!(store.count_projects_for_owner("user-1").await.unwrap(), 2);
    store.begin_retirement("new").await.unwrap();
    assert_eq!(store.count_projects_for_owner("user-1").await.unwrap(), 2);
    let sessions = DatabaseSessionStore::new(storage).await.unwrap();
    for (id, project) in [("session-a", first), ("session-b", second)] {
        let record = SessionRecord {
            execution_node_id: project.execution_node_id,
            created_at: 0,
            last_activity: 0,
            project_id: Some(project.project_id),
            ..test_session_record(id)
        };
        sessions.insert_session_record(&record).await.unwrap();
    }
    let query = SessionQuery {
        user_id: Some("user-1".into()),
        execution_node_id: Some("worker-b".into()),
        ..Default::default()
    };
    let records = sessions.list_session_records(&query).await.unwrap();
    assert_eq!(
        records
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>(),
        vec!["session-b"]
    );
    assert_eq!(sessions.count_session_records(&query).await.unwrap(), 1);
}

#[tokio::test]
async fn acknowledged_removal_wins_over_delayed_refusal() {
    let store = StorageProjectStore::in_memory().await.unwrap();
    let id = store
        .create_project_for_owner("A", Path::new("/a"), "owner")
        .await
        .unwrap()
        .project_id;
    store.begin_retirement(&id).await.unwrap();
    store.begin_retirement(&id).await.unwrap();
    store.cancel_retirement(&id).await.unwrap();
    store.delete_project(&id).await.unwrap();
    store.cancel_retirement(&id).await.unwrap();
    assert!(store.get_project(&id).await.unwrap().is_none());
}
