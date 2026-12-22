use super::{ProjectStore, StorageProjectStore};
use crate::test_support::test_session_record;
use crate::{
    migration,
    session::{DatabaseSessionStore, SessionQuery, SessionRecord, SessionStore},
};
use std::{path::Path, sync::Arc};
use talos_error::ErrorCode;
use talos_storage::{SqliteStorage, Storage};

#[tokio::test]
async fn project_bindings_and_session_lists_preserve_node_affinity() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    migration::run_migrations(storage.pool(), &migration::test_migrations_dir())
        .await
        .unwrap();
    let store = StorageProjectStore::new(storage.clone()).await.unwrap();
    let first = store
        .create_project("p-a", "user-1", "worker-a", "A", Path::new("/a"), 10)
        .await
        .unwrap();
    let second = store
        .create_project("p-b", "user-1", "worker-b", "B", Path::new("/b"), 20)
        .await
        .unwrap();
    assert_ne!(first.project_id, second.project_id);
    assert_eq!(first.name, "A");
    assert_eq!(first.directory, Path::new("/a"));
    assert_eq!(first.created_at, 10);
    assert_eq!(first.updated_at, 10);
    assert!(!first.pending);
    assert!(!first.retiring);
    assert_eq!(store.count_projects_for_owner("user-1").await.unwrap(), 2);

    let duplicate = store
        .create_project("p-dup", "user-1", "worker-a", "Dup", Path::new("/a"), 30)
        .await
        .unwrap_err();
    assert!(duplicate.is_code(ErrorCode::Conflict));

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
    let listed = store.list_projects("user-1", None).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].session_count, 1);
    assert_eq!(listed[1].session_count, 1);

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
async fn single_tx_rename_and_delete_enforce_ownership_and_references() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    migration::run_migrations(storage.pool(), &migration::test_migrations_dir())
        .await
        .unwrap();
    let store = StorageProjectStore::new(storage.clone()).await.unwrap();
    let sessions = DatabaseSessionStore::new(storage.clone()).await.unwrap();

    let created = store
        .create_project(
            "p-1",
            "owner",
            "embedded",
            "Initial",
            Path::new("/repo"),
            100,
        )
        .await
        .unwrap();
    assert!(store
        .rename_project(&created.project_id, "other", "Stolen", 150)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    let renamed = store
        .rename_project(&created.project_id, "owner", "Renamed", 200)
        .await
        .unwrap();
    assert_eq!(renamed.name, "Renamed");
    assert_eq!(renamed.updated_at, 200);
    assert_eq!(renamed.directory, Path::new("/repo"));

    let session = SessionRecord {
        execution_node_id: "embedded".into(),
        user_id: "owner".into(),
        project_id: Some(created.project_id.clone()),
        ..test_session_record("bound-session")
    };
    sessions.insert_session_record(&session).await.unwrap();
    assert!(store
        .delete_project(&created.project_id, "owner")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    storage
        .execute(
            "DELETE FROM sessions WHERE session_key = ?",
            &["bound-session"],
        )
        .await
        .unwrap();
    assert!(store
        .delete_project(&created.project_id, "other")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    store
        .delete_project(&created.project_id, "owner")
        .await
        .unwrap();
    assert!(store
        .get_project(&created.project_id)
        .await
        .unwrap()
        .is_none());
}
