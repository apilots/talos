use crate::test_support::test_session_record;
use std::path::PathBuf;

use super::*;
use crate::project::{ProjectStore, StorageProjectStore};
use talos_storage::Storage;
use talos_types::talos::{SessionSourceProvider, SessionSourceType};
use talos_types::{ModelRef, ModelSelection, SessionConf};

#[path = "personal_agent_compatibility_tests.rs"]
mod personal_agent_compatibility_tests;

fn record(
    id: &str,
    user_id: &str,
    project_id: Option<String>,
    current_directory: Option<PathBuf>,
) -> SessionRecord {
    SessionRecord {
        agent_id: "agent-a".to_string(),
        user_id: user_id.to_string(),
        source_type: SessionSourceType::Im,
        source_provider: SessionSourceProvider::Telegram,
        workspace_id: "workspace-alpha".to_string(),
        project_id,
        current_directory,
        ..test_session_record(id)
    }
}

async fn store() -> DatabaseSessionStore {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    DatabaseSessionStore::new(storage).await.unwrap()
}

#[test]
fn test_normalized_optional_string_treats_blank_as_none() {
    assert_eq!(DatabaseSessionStore::normalized_optional_string(None), None);
    assert_eq!(
        DatabaseSessionStore::normalized_optional_string(Some(String::new())),
        None
    );
    assert_eq!(
        DatabaseSessionStore::normalized_optional_string(Some("   ".to_string())),
        None
    );
    assert_eq!(
        DatabaseSessionStore::normalized_optional_string(Some(" project-1 ".to_string())),
        Some("project-1".to_string())
    );
}

#[tokio::test]
async fn session_binding_roundtrip_excludes_executable_settings() {
    let store = with_projects("laptop-1").await;
    let mut record = record(
        "session-1",
        "user-1",
        Some("project-1".to_string()),
        Some(PathBuf::from("/repo")),
    );
    record.session_kind = talos_types::SessionKind::Talo;
    record.execution_node_id = "laptop-1".to_string();
    record.conf = SessionConf {
        model_selection: Some(ModelSelection {
            agent_options: None,
            model_ref: ModelRef {
                provider: "deepseek".to_string(),
                id: "deepseek-v4-flash".to_string(),
            },
            reasoning_effort: None,
        }),
        ..SessionConf::default()
    };

    store.insert_session_record(&record).await.unwrap();
    let loaded = store
        .get_session_record("session-1")
        .await
        .unwrap()
        .unwrap();

    assert_eq!(loaded, record.into_binding());
}

#[tokio::test]
async fn binding_scan_uses_creation_time_and_id_across_pages() {
    let store = store().await;
    for (id, created_at) in [("b", 2), ("a", 2), ("c", 3), ("d", 1)] {
        let mut row = record(id, "user-1", None, None);
        row.created_at = created_at;
        row.last_activity = 10 - created_at;
        store.insert_session_record(&row).await.unwrap();
    }
    let mut query = SessionQuery {
        limit: Some(1),
        exclude_read_only: true,
        ..Default::default()
    };
    for expected in ["c", "a", "b", "d"] {
        let rows = store.list_session_records(&query).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, expected);
        query.after = Some(SessionPageCursor {
            timestamp: rows[0].created_at,
            session_id: rows[0].id.clone(),
        });
    }
    assert!(store.list_session_records(&query).await.unwrap().is_empty());
}

#[tokio::test]
async fn subagent_binding_roundtrips() {
    let store = store().await;
    let mut child = record("child-1", "user-1", None, None);
    child.execution_node_id = "retired".into();
    child.tree_root_session_id = Some("root-session".into());
    store.insert_session_record(&child).await.unwrap();
    assert_eq!(
        store.get_session_record("child-1").await.unwrap().unwrap(),
        child.clone().into_binding()
    );
    store
        .storage
        .execute(
            "INSERT INTO computer_deletions(node_id,owner_user_id) VALUES('retired','user-1')",
            &[],
        )
        .await
        .unwrap();
    assert!(store
        .list_session_records(&SessionQuery::default())
        .await
        .unwrap()
        .is_empty());
    let tree = SessionQuery {
        tree_scope: SessionTreeScope::SubagentTree {
            tree_root_session_id: "root-session".into(),
        },
        ..Default::default()
    };
    assert_eq!(
        store.list_session_records(&tree).await.unwrap(),
        vec![child.into_binding()]
    );
}

#[tokio::test]
async fn delete_session_tree_removes_runtime_rows_and_history() {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    let root = record("root-session", "user-1", None, None);
    let mut child = record("child-session", "user-1", None, None);
    child.tree_root_session_id = Some(root.id.clone());
    store.insert_session_record(&root).await.unwrap();
    store.insert_session_record(&child).await.unwrap();
    for session_id in [&root.id, &child.id] {
        storage
            .execute(
                "INSERT INTO agent_command_idempotency (session_id, command, idempotency_key, request_hash, request_id, turn_id, message_id, status, lease_id, lease_expires_at, created_at, updated_at) VALUES (?, 'turn_submission', 'key-1', 'hash-1', 'request-1', 'turn-1', 'message-1', 'reserved', 'lease-1', 2, 1, 1)",
                &[session_id],
            )
            .await
            .unwrap();
    }

    assert!(store.delete_session_tree(&root.id).await.unwrap());

    let counts = storage
        .query(
            "SELECT (SELECT COUNT(*) FROM sessions) AS sessions, (SELECT COUNT(*) FROM agent_command_idempotency) AS idempotency_keys",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        (
            counts[0].get_i64("sessions"),
            counts[0].get_i64("idempotency_keys"),
        ),
        (Some(0), Some(0))
    );
}

#[tokio::test]
async fn test_delete_session_record_removes_session() {
    let store = store().await;
    let record = record("session-1", "user-1", None, None);
    store.insert_session_record(&record).await.unwrap();

    assert!(store.delete_session_record("session-1").await.unwrap());
    assert!(store
        .get_session_record("session-1")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn test_list_session_records_filters_by_project_id() {
    let store = with_projects("embedded").await;
    store
        .insert_session_record(&record(
            "session-1",
            "user-1",
            Some("project-1".to_string()),
            None,
        ))
        .await
        .unwrap();
    store
        .insert_session_record(&record(
            "session-2",
            "user-1",
            Some("project-2".to_string()),
            None,
        ))
        .await
        .unwrap();

    let records = store
        .list_session_records(&SessionQuery {
            project_id: Some("project-1".to_string()),
            ..SessionQuery::default()
        })
        .await
        .unwrap();

    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, "session-1");
}

#[tokio::test]
async fn test_list_session_records_respects_limit_and_offset() {
    let store = store().await;
    store
        .insert_session_record(&record("session-1", "user-1", None, None))
        .await
        .unwrap();
    store
        .insert_session_record(&record("session-2", "user-1", None, None))
        .await
        .unwrap();
    store
        .insert_session_record(&record("session-3", "user-1", None, None))
        .await
        .unwrap();

    let records = store
        .list_session_records(&SessionQuery {
            limit: Some(1),
            offset: Some(1),
            ..SessionQuery::default()
        })
        .await
        .unwrap();

    assert_eq!(records.len(), 1);
}

#[tokio::test]
async fn test_list_projects_returns_session_count() {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    let project_store = StorageProjectStore::new(storage).await.unwrap();
    let project = project_store
        .create_project_for_owner("repo", &PathBuf::from("/repo"), "user-1")
        .await
        .unwrap();
    store
        .insert_session_record(&record(
            "session-1",
            "user-1",
            Some(project.project_id.clone()),
            None,
        ))
        .await
        .unwrap();

    assert!(project_store
        .list_projects("other", None)
        .await
        .unwrap()
        .is_empty());
    assert!(project_store
        .list_projects("user-1", Some("other"))
        .await
        .unwrap()
        .is_empty());
    let projects = project_store
        .list_projects("user-1", Some("embedded"))
        .await
        .unwrap();

    assert_eq!(projects[0].session_count, 1);
}

#[tokio::test]
async fn read_only_history_cannot_execute_or_enter_remote_list() {
    let store = store().await;
    let missing = store
        .ensure_worker_execution_session("missing")
        .await
        .unwrap_err();
    assert!(missing.is_code(talos_error::ErrorCode::ResourceNotFound));
    let old = record("legacy", "alice", None, None);
    store.insert_session_record(&old).await.unwrap();
    store
        .storage
        .execute(
            "UPDATE sessions SET read_only=1 WHERE session_key=?",
            &["legacy"],
        )
        .await
        .unwrap();
    let error = store
        .ensure_worker_execution_session("legacy")
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert_eq!(
        store
            .get_session_record("legacy")
            .await
            .unwrap()
            .unwrap()
            .id,
        "legacy"
    );
    store
        .insert_session_record(&record("new", "alice", None, None))
        .await
        .unwrap();
    store.ensure_worker_execution_session("new").await.unwrap();
    let remote = store
        .list_session_records(&SessionQuery {
            exclude_read_only: true,
            limit: Some(1),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        remote
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>(),
        vec!["new"]
    );
}

#[tokio::test]
async fn migration_preserves_read_only_session_visibility() {
    use crate::sqlite_helpers::sqlite_before_migration;
    let storage = sqlite_before_migration(202612200023).await;
    for (id, architecture) in [
        ("legacy", "legacy_read_only"),
        ("replica", "replica_read_only"),
        ("live", "worker"),
    ] {
        sqlx::query("INSERT INTO sessions(session_key,user_id,agent_id,workspace_id,source_type,source_provider,created_at,execution_architecture) VALUES (?,'alice','agent','workspace','http','http',1,?)")
            .bind(id)
            .bind(architecture)
            .execute(storage.pool())
            .await
            .unwrap();
    }
    crate::migration::run_migrations(storage.pool(), &crate::migration::test_migrations_dir())
        .await
        .unwrap();
    let store = DatabaseSessionStore::new(std::sync::Arc::new(storage))
        .await
        .unwrap();
    assert_eq!(store.profile_counts("alice", false).await.unwrap().0, 3);
    assert_eq!(store.profile_counts("alice", true).await.unwrap().0, 1);
    for id in ["legacy", "replica"] {
        assert!(store.get_session_record(id).await.unwrap().is_some());
        assert!(store
            .ensure_worker_execution_session(id)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::InvalidRequest));
    }
    store.ensure_worker_execution_session("live").await.unwrap();
}

async fn with_projects(node: &str) -> DatabaseSessionStore {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let mut tx = storage.begin_transaction().await.unwrap();
    tx.execute("INSERT INTO projects(project_id,user_id,execution_node_id) VALUES('project-1','user-1',?),('project-2','user-1',?)",&[node,node]).await.unwrap();
    tx.commit().await.unwrap();
    DatabaseSessionStore::new(storage).await.unwrap()
}

#[tokio::test]
async fn local_retirement_retries_leave_new_and_foreign_bindings_alone() {
    let store = store().await;
    for (id, owner) in [("old", "u"), ("foreign", "other"), ("new", "u")] {
        if id == "new" {
            store
                .record_local_registration_removal("u", "removed")
                .await
                .unwrap();
        }
        store
            .insert_session_record(&record(id, owner, None, None))
            .await
            .unwrap();
        store
            .storage
            .execute(
                "INSERT INTO projects(project_id,user_id) VALUES(?,?)",
                &[id, owner],
            )
            .await
            .unwrap();
    }
    assert!(store
        .retire_local_registration("other", "removed")
        .await
        .is_err());
    for _ in 0..2 {
        store
            .retire_local_registration("u", "removed")
            .await
            .unwrap();
        for (id, node) in [
            ("old", "removed"),
            ("new", "embedded"),
            ("foreign", "embedded"),
        ] {
            let rows = store.storage.query("SELECT 1 FROM sessions s JOIN projects p ON p.project_id=s.session_key WHERE s.session_key=?1 AND s.execution_node_id=?2 AND p.execution_node_id=?2", &[id,node]).await.unwrap();
            assert_eq!(rows.len(), 1, "{id}");
        }
    }
}
