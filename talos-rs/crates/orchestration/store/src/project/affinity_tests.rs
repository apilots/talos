use super::{ProjectStore, StorageProjectStore};
use crate::test_support::test_session_record;
use crate::{
    migration,
    session::{DatabaseSessionStore, SessionQuery, SessionRecord, SessionStore},
};
use sqlx::Row;
use std::{path::Path, sync::Arc};
use talos_storage::SqliteStorage;

async fn storage_before_affinity() -> Arc<SqliteStorage> {
    Arc::new(crate::sqlite_helpers::sqlite_before_migration(202610110002).await)
}
async fn history(storage: &Arc<SqliteStorage>, id: &str, node: &str) {
    sqlx::query("INSERT INTO sessions(session_key,agent_id,workspace_id,project_id,user_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity,execution_node_id) VALUES (?,'default','workspace-1','project-1','user-1','desktop','sdk','null','{}',?,1,1,?)")
        .bind(id).bind(serde_json::to_string(&talos_types::SessionUsage::default()).unwrap())
        .bind(node).execute(storage.pool()).await.unwrap();
}
async fn projects(storage: &SqliteStorage) {
    for (id, path) in [("project-1", "/project"), ("unused", "/unused")] {
        sqlx::query("INSERT INTO projects(project_id,name,user_id,directory,created_at,updated_at) VALUES (?, 'Project', 'user-1', ?, 1, 1)").bind(id).bind(path).execute(storage.pool()).await.unwrap();
    }
}

#[tokio::test]
async fn migration_uses_single_historical_node_and_leaves_session_binding_unchanged() {
    let storage = storage_before_affinity().await;
    projects(&storage).await;
    history(&storage, "session-1", "worker-a").await;
    crate::sqlite_helpers::migrate_before(storage.pool(), 202612200001).await;
    let project_node: String =
        sqlx::query_scalar("SELECT execution_node_id FROM projects WHERE project_id='project-1'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(project_node, "worker-a");
    let unused_node: String =
        sqlx::query_scalar("SELECT execution_node_id FROM projects WHERE project_id='unused'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(unused_node, "embedded");
    let node: String =
        sqlx::query_scalar("SELECT execution_node_id FROM sessions WHERE session_key='session-1'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(node, "worker-a");
}

#[tokio::test]
async fn migration_rejects_multi_node_history_without_changing_schema_or_sessions() {
    let storage = storage_before_affinity().await;
    projects(&storage).await;
    history(&storage, "session-1", "worker-a").await;
    history(&storage, "session-2", "worker-b").await;
    assert!(
        migration::run_migrations(storage.pool(), &migration::test_migrations_dir())
            .await
            .is_err()
    );
    let columns = sqlx::query("PRAGMA table_info(projects)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    assert!(!columns
        .iter()
        .any(|row| row.get::<String, _>("name") == "execution_node_id"));
    let nodes: Vec<String> =
        sqlx::query_scalar("SELECT execution_node_id FROM sessions ORDER BY session_key")
            .fetch_all(storage.pool())
            .await
            .unwrap();
    assert_eq!(nodes, vec!["worker-a", "worker-b"]);
}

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
