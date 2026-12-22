use super::WorkerExecutionStore;
use agent_protocol::ProjectDetails;

fn project(id: &str, directory: &str) -> ProjectDetails {
    ProjectDetails {
        project_id: id.into(),
        name: "Original".into(),
        directory: directory.into(),
        created_at: 1,
        updated_at: 1,
    }
}

#[tokio::test]
async fn repeated_import_preserves_renamed_project_after_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    let original = project("project", "/workspace/project");
    store
        .import_project("alice", original.clone())
        .await
        .unwrap();
    let renamed = store
        .rename_project("alice", "project", "Updated")
        .await
        .unwrap();
    let imported = store.import_project("alice", original).await.unwrap();
    assert_eq!(imported.name, "Updated");
    assert_eq!(imported.updated_at, renamed.updated_at);
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    let saved = reopened.read_project("alice", "project").await.unwrap();
    assert_eq!(saved.name, "Updated");
    assert_eq!(saved.directory, "/workspace/project");
    assert_eq!(saved.updated_at, renamed.updated_at);
}

#[tokio::test]
async fn directory_uniqueness_is_scoped_to_owner() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    store
        .import_project("alice", project("first", "/workspace/shared"))
        .await
        .unwrap();
    assert!(store
        .import_project("alice", project("second", "/workspace/shared"))
        .await
        .is_err());
    assert!(store.read_project("alice", "second").await.is_err());
    store
        .import_project("bob", project("second", "/workspace/shared"))
        .await
        .unwrap();
    assert!(store.read_project("bob", "first").await.is_err());
    let page = store
        .list_project_details(
            "bob",
            agent_protocol::ProjectListQuery {
                ids: vec!["first".into(), "second".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.projects, vec![project("second", "/workspace/shared")]);
    assert_eq!(
        store.read_project("bob", "second").await.unwrap().directory,
        "/workspace/shared"
    );
}

#[tokio::test]
async fn retired_project_cannot_be_resurrected_by_old_import() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    let original = project("project", "/workspace/project");
    store
        .import_project("alice", original.clone())
        .await
        .unwrap();
    assert!(store.retire_project("bob", "project").await.is_err());
    assert_eq!(
        store.read_project("alice", "project").await.unwrap(),
        original
    );
    store.retire_project("alice", "project").await.unwrap();
    store.retire_project("alice", "project").await.unwrap();
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    let _ = reopened.import_project("alice", original).await;
    assert!(reopened.read_project("alice", "project").await.is_err());
}
