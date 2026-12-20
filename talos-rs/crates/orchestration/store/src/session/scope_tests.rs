use crate::test_support::test_session_record;
use std::path::PathBuf;

use super::*;
use crate::project::{ProjectStore, StorageProjectStore};
use serde_json::Value;
use talos_agent_api::AgentTurnRef;
use talos_storage::{Row, Storage};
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
        channel_id: Some("group-1".to_string()),
        thread_id: Some("topic-1".to_string()),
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
async fn test_insert_and_get_session_record_roundtrip() {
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

    assert_eq!(loaded, record);
}

#[tokio::test]
async fn subagent_identity_roundtrips_and_rejects_duplicate_tree_path() {
    let store = store().await;
    let parent = AgentTurnRef {
        session_id: "root-session".to_string(),
        turn_id: "root-turn".to_string(),
    };
    let mut child = record("child-1", "user-1", None, None);
    child.tree_identity = SessionTreeIdentity::Subagent {
        parent: parent.clone(),
        tree_root_session_id: "root-session".to_string(),
        path: "/root/reviewer".parse().unwrap(),
    };
    store.insert_session_record(&child).await.unwrap();

    let loaded = store.get_session_record("child-1").await.unwrap().unwrap();
    assert_eq!(loaded, child);

    let mut duplicate = record("child-2", "user-1", None, None);
    duplicate.tree_identity = SessionTreeIdentity::Subagent {
        parent,
        tree_root_session_id: "root-session".to_string(),
        path: "/root/reviewer".parse().unwrap(),
    };
    assert!(store.insert_session_record(&duplicate).await.is_err());
}

#[tokio::test]
async fn delete_session_tree_removes_runtime_rows_and_history() {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    let root = record("root-session", "user-1", None, None);
    let mut child = record("child-session", "user-1", None, None);
    child.tree_identity = SessionTreeIdentity::Subagent {
        parent: AgentTurnRef {
            session_id: root.id.clone(),
            turn_id: "root-turn".to_string(),
        },
        tree_root_session_id: root.id.clone(),
        path: "/root/reviewer".parse().unwrap(),
    };
    store.insert_session_record(&root).await.unwrap();
    store.insert_session_record(&child).await.unwrap();
    for session_id in [&root.id, &child.id] {
        storage
            .execute(
                "INSERT INTO agent_events (session_id, turn_id, sequence, occurred_at, persisted_at, payload_json) VALUES (?, 'turn-1', 1, 1, 1, '{}')",
                &[session_id],
            )
            .await
            .unwrap();
        storage
            .execute(
                "INSERT INTO agent_active_turns (session_id, turn_id, state, last_event_seq, updated_at) VALUES (?, 'turn-1', 'running', 1, 1)",
                &[session_id],
            )
            .await
            .unwrap();
        storage
            .execute(
                "INSERT INTO agent_command_idempotency (session_id, command, idempotency_key, request_hash, request_id, turn_id, message_id, status, lease_id, lease_expires_at, created_at, updated_at) VALUES (?, 'turn_submission', 'key-1', 'hash-1', 'request-1', 'turn-1', 'message-1', 'reserved', 'lease-1', 2, 1, 1)",
                &[session_id],
            )
            .await
            .unwrap();
        storage
            .execute(
                "INSERT INTO session_command_revisions (session_id, owner_user_id, history_generation, command, idempotency_key, request_id, request_hash, turn_id, outcome, committed_event_seq) VALUES (?, 'user-1', 0, 'turn_submission', 'key-1', 'request-1', 'hash-1', 'turn-1', 'accepted', 1)",
                &[session_id],
            )
            .await
            .unwrap();
    }

    assert!(store.delete_session_tree(&root.id).await.unwrap());

    let counts = storage
        .query(
            "SELECT (SELECT COUNT(*) FROM sessions) AS sessions, (SELECT COUNT(*) FROM agent_events) AS events, (SELECT COUNT(*) FROM agent_active_turns) AS active_turns, (SELECT COUNT(*) FROM agent_command_idempotency) AS idempotency_keys, (SELECT COUNT(*) FROM session_command_revisions) AS command_revisions",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        (
            counts[0].get_i64("sessions"),
            counts[0].get_i64("events"),
            counts[0].get_i64("active_turns"),
            counts[0].get_i64("idempotency_keys"),
            counts[0].get_i64("command_revisions"),
        ),
        (Some(0), Some(0), Some(0), Some(0), Some(0))
    );
    assert_eq!(
        storage
            .query("SELECT COUNT(*) AS count FROM visible_agent_events", &[])
            .await
            .unwrap()[0]
            .get_i64("count"),
        Some(0)
    );
}

#[tokio::test]
async fn incompatible_typed_conf_is_rejected_on_read() {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    let record = record("session-1", "user-1", None, None);
    store.insert_session_record(&record).await.unwrap();
    storage
        .update(
            "sessions",
            &Row::new(
                vec!["conf_json".to_string()],
                vec![Value::String("\"invalid\"".to_string())],
            ),
            "session_key = ?",
            &["session-1"],
        )
        .await
        .unwrap();

    let error = store
        .get_session_record("session-1")
        .await
        .expect_err("invalid session conf should fail");

    assert!(error
        .to_string()
        .contains("parse session 'session-1' conf_json"));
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

    let projects = project_store.list_projects().await.unwrap();

    assert_eq!(projects[0].session_count, 1);
}

#[tokio::test]
async fn legacy_history_remains_readable_but_cannot_become_worker_execution() {
    let store = store().await;
    let old = record("legacy", "alice", None, None);
    store.insert_session_record(&old).await.unwrap();
    store
        .storage
        .execute(
            "UPDATE sessions SET execution_architecture='legacy_read_only' WHERE session_key=?",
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
            worker_execution_only: true,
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

async fn with_projects(node: &str) -> DatabaseSessionStore {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let mut tx = storage.begin_transaction().await.unwrap();
    tx.execute("INSERT INTO projects(project_id,user_id,execution_node_id) VALUES('project-1','user-1',?),('project-2','user-1',?)",&[node,node]).await.unwrap();
    tx.commit().await.unwrap();
    DatabaseSessionStore::new(storage).await.unwrap()
}
