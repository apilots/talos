use crate::test_support::test_session_record;
use std::path::PathBuf;

use super::*;
use crate::project::{ProjectStore, SqliteProjectStore};
use talos_storage::Storage;
use talos_types::talos::{SessionSourceProvider, SessionSourceType};
use talos_types::{ModelRef, ModelSelection, SessionConf};

#[path = "agent_compatibility_tests.rs"]
mod agent_compatibility_tests;

fn record(
    id: &str,
    user_id: &str,
    project_id: Option<String>,
    current_directory: Option<PathBuf>,
) -> SessionRecord {
    SessionRecord {
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        user_id: user_id.to_string(),
        source_type: SessionSourceType::Http,
        source_provider: SessionSourceProvider::Http,
        workspace_id: "workspace-alpha".to_string(),
        project_id,
        current_directory,
        ..test_session_record(id)
    }
}

async fn store() -> SqliteSessionStore {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    SqliteSessionStore::new(storage).await.unwrap()
}

#[test]
fn test_normalized_optional_string_treats_blank_as_none() {
    assert_eq!(SqliteSessionStore::normalized_optional_string(None), None);
    assert_eq!(
        SqliteSessionStore::normalized_optional_string(Some(String::new())),
        None
    );
    assert_eq!(
        SqliteSessionStore::normalized_optional_string(Some("   ".to_string())),
        None
    );
    assert_eq!(
        SqliteSessionStore::normalized_optional_string(Some(" project-1 ".to_string())),
        Some("project-1".to_string())
    );
}

#[tokio::test]
async fn session_binding_roundtrip_excludes_executable_settings() {
    let store = with_projects().await;
    let mut record = record(
        "session-1",
        "user-1",
        Some("project-1".to_string()),
        Some(PathBuf::from("/repo")),
    );
    record.session_kind = talos_types::SessionKind::Standard;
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

    assert_eq!(loaded, record.binding());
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
    child.tree_root_session_id = Some("root-session".into());
    store.insert_session_record(&child).await.unwrap();
    assert_eq!(
        store.get_session_record("child-1").await.unwrap().unwrap(),
        child.binding()
    );
    let tree = SessionQuery {
        tree_scope: SessionTreeScope::SubagentTree {
            tree_root_session_id: "root-session".into(),
        },
        ..Default::default()
    };
    assert_eq!(
        store.list_session_records(&tree).await.unwrap(),
        vec![child.binding()]
    );
}

#[tokio::test]
async fn delete_session_tree_removes_root_and_child_bindings() {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let store = SqliteSessionStore::new(storage.clone()).await.unwrap();
    let root = record("root-session", "user-1", None, None);
    let mut child = record("child-session", "user-1", None, None);
    child.tree_root_session_id = Some(root.id.clone());
    store.insert_session_record(&root).await.unwrap();
    store.insert_session_record(&child).await.unwrap();
    assert!(store.delete_session_tree(&root.id).await.unwrap());
    for id in [&root.id, &child.id] {
        assert!(store.get_session_record(id).await.unwrap().is_none());
    }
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
    let store = with_projects().await;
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
    let store = SqliteSessionStore::new(storage.clone()).await.unwrap();
    let project_store = SqliteProjectStore::new(storage).await.unwrap();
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
        .list_projects("other")
        .await
        .unwrap()
        .is_empty());
    let projects = project_store.list_projects("user-1").await.unwrap();

    assert_eq!(projects[0].session_count, 1);
}

#[tokio::test]
async fn read_only_history_cannot_execute_or_enter_remote_list() {
    let store = store().await;
    let missing = store.ensure_execution_session("missing").await.unwrap_err();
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
    let error = store.ensure_execution_session("legacy").await.unwrap_err();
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
    store.ensure_execution_session("new").await.unwrap();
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

async fn with_projects() -> SqliteSessionStore {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let mut tx = storage.begin_transaction().await.unwrap();
    tx.execute(
        "INSERT INTO projects(project_id,user_id,name,directory) VALUES('project-1','user-1','Project 1','/project-1'),('project-2','user-1','Project 2','/project-2')",
        &[],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    SqliteSessionStore::new(storage).await.unwrap()
}

#[tokio::test]
async fn session_kind_is_derived_as_standard_across_create_list_restart_and_fork() {
    use crate::sqlite_helpers::StorageQueryExt;

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("talos.db");

    // 1. Create and verify schema drops sessions.session_kind.
    let storage = crate::sqlite_helpers::file_backed_sqlite(&db_path, 5).await;
    assert!(!storage
        .exists(
            "SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'session_kind'",
            &[],
        )
        .await
        .unwrap());

    let store = SqliteSessionStore::new(storage.clone()).await.unwrap();
    let mut source = record("source-session", "alice", None, None);
    source.provider_kind = crate::execution::test_fixtures::session().provider_kind;
    source.bound_agent_id = crate::execution::test_fixtures::session().bound_agent_id;
    source.workspace_id = "workspace".into();
    let default_selection = ModelSelection {
        agent_options: None,
        model_ref: ModelRef {
            provider: "deepseek".to_string(),
            id: "deepseek-v4-flash".to_string(),
        },
        reasoning_effort: None,
    };
    source.conf.model_selection = Some(default_selection.clone());
    store.insert_session_record(&source).await.unwrap();

    let binding = store.get_session_record(&source.id).await.unwrap().unwrap();
    assert_eq!(binding.session_kind, talos_types::SessionKind::Standard);
    let hydrated = store
        .load_hydrated_session(&source.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hydrated.session_kind, talos_types::SessionKind::Standard);
    let listed = store
        .list_hydrated_sessions(&SessionQuery::default())
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].0.session_kind, talos_types::SessionKind::Standard);

    // 2. Restart (drop and reopen file-backed DB).
    drop(store);
    drop(storage);
    let reopened_storage = crate::sqlite_helpers::file_backed_sqlite(&db_path, 5).await;
    let reopened_store = SqliteSessionStore::new(reopened_storage.clone())
        .await
        .unwrap();
    let reopened_binding = reopened_store
        .get_session_record(&source.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reopened_binding.session_kind,
        talos_types::SessionKind::Standard
    );
    let reopened_list = reopened_store
        .list_session_records(&SessionQuery::default())
        .await
        .unwrap();
    assert_eq!(reopened_list.len(), 1);
    assert_eq!(
        reopened_list[0].session_kind,
        talos_types::SessionKind::Standard
    );

    // 3. Fork on the execution store and complete the product session upsert.
    let exec_store = crate::SqliteExecutionStore::open_current(&db_path)
        .await
        .unwrap();
    let exec_source = crate::execution::test_fixtures::session();
    let mut exec_ctx = exec_source.clone();
    exec_ctx.session_id = source.id.clone();
    exec_ctx.workspace.workspace_id = source.workspace_id.clone();
    let exec_target = agent_protocol::AgentSessionContext {
        definition: None,
        session_id: "forked-session".into(),
        ..exec_ctx.clone()
    };
    let mut cmd = crate::execution::test_fixtures::command();
    if let agent_protocol::AgentExecutionCommand::Input { params } = &mut cmd {
        params.identity.session_id = source.id.clone();
    }
    let mut started = crate::execution::test_fixtures::event(
        1,
        talos_agent_api::AgentEventPayload::TurnStarted(talos_agent_api::AgentTurnStarted {}),
    );
    started.identity.session_id = source.id.clone();
    let mut completed = crate::execution::test_fixtures::event(
        2,
        talos_agent_api::AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    completed.identity.session_id = source.id.clone();
    exec_store
        .admit(
            &exec_ctx,
            &cmd,
            vec![started],
            &crate::execution::test_fixtures::checkpoint(1),
        )
        .await
        .unwrap();
    exec_store
        .append(
            &exec_ctx,
            vec![completed],
            &crate::execution::test_fixtures::checkpoint(2),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();

    let crate::SessionFork::Prepared(prepared) = exec_store
        .prepare_session_fork(&exec_ctx, &exec_target, "turn")
        .await
        .unwrap()
    else {
        panic!("expected a fresh fork")
    };
    let copied = prepared.commit().await.unwrap();
    assert!(copied > 0);

    let mut forked = source.clone();
    forked.id = exec_target.session_id.clone();
    reopened_store
        .insert_session_in_workspace(&forked, &exec_ctx.workspace.user_id)
        .await
        .unwrap();

    // Restart again and verify both source and forked sessions keep sessionKind == standard.
    drop(exec_store);
    drop(reopened_store);
    drop(reopened_storage);
    let final_storage = crate::sqlite_helpers::file_backed_sqlite(&db_path, 5).await;
    let final_store = SqliteSessionStore::new(final_storage).await.unwrap();
    let final_hydrated = final_store
        .list_hydrated_sessions(&SessionQuery::default())
        .await
        .unwrap();
    assert_eq!(final_hydrated.len(), 2);
    for (item, _) in &final_hydrated {
        assert_eq!(item.session_kind, talos_types::SessionKind::Standard);
        let wire = serde_json::to_value(talos_types::SessionInfo {
            provider_kind: item.provider_kind,
            bound_agent_id: item.bound_agent_id.clone(),
            node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            id: item.id.clone(),
            session_kind: item.session_kind,
            title: item.title.clone(),
            user_id: item.user_id.clone(),
            source_type: item.source_type.clone(),
            source_provider: item.source_provider.clone(),
            model_selection: item
                .conf
                .model_selection
                .clone()
                .unwrap_or_else(|| default_selection.clone()),
            configured_default_mode: None,
            effective_mode: None,
            created_at: item.created_at,
            last_activity: item.last_activity,
            message_count: item.message_count,
            usage: item.usage.clone(),
            project_id: item.project_id.clone(),
            current_directory: item.current_directory.clone(),
            pinned: item.pinned,
        })
        .unwrap();
        assert_eq!(wire["sessionKind"], serde_json::json!("standard"));
    }
}

#[tokio::test]
async fn activity_pages_filter_before_limiting_and_break_ties_by_session_id() {
    let store = store().await;
    for (id, activity) in [("a", 10), ("b", 10), ("c", 20), ("pinned", 30)] {
        let mut row = record(id, "owner", None, None);
        row.created_at = 1;
        row.last_activity = activity;
        row.pinned = id == "pinned";
        store.insert_session_record(&row).await.unwrap();
    }
    let mut query = SessionQuery {
        user_id: Some("owner".into()),
        pinned: Some(false),
        without_project: true,
        limit: Some(2),
        ..Default::default()
    };
    let page = store.list_hydrated_sessions(&query).await.unwrap();
    assert_eq!(
        page.iter().map(|(s, _)| s.id.as_str()).collect::<Vec<_>>(),
        ["c", "a"]
    );
    query.after = Some(SessionPageCursor {
        timestamp: page[1].0.last_activity,
        session_id: page[1].0.id.clone(),
    });
    let tail = store.list_hydrated_sessions(&query).await.unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].0.id, "b");
}

#[tokio::test]
async fn swarm_private_tree_is_excluded_before_count_and_paging() {
    let storage = crate::in_memory_storage().await.unwrap();
    let store = SqliteSessionStore::new(storage.clone()).await.unwrap();
    for (id, at) in [("member", 4), ("child", 3), ("first", 2), ("second", 1)] {
        let mut row = record(id, "alice", None, None);
        row.created_at = at;
        row.last_activity = at;
        if id == "child" {
            row.tree_root_session_id = Some("member".into());
        }
        store.insert_session_record(&row).await.unwrap();
    }
    sqlx::query("INSERT INTO swarm_private_roots VALUES ('member','task','assignment')")
        .execute(storage.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO child_sessions(session_id,root_id,agent_path,provider_kind,user_id,workspace_id,parent_json,created_at,last_activity)
                 VALUES ('pending','member','/worker','kernel','alice','workspace-alpha','{}',1,1)")
        .execute(storage.pool()).await.unwrap();
    let mut query = SessionQuery {
        limit: Some(1),
        ..Default::default()
    };
    assert_eq!(store.count_session_records(&query).await.unwrap(), 2);
    for (offset, id) in [(0, "first"), (1, "second")] {
        query.offset = Some(offset);
        assert_eq!(store.list_session_records(&query).await.unwrap()[0].id, id);
        assert_eq!(
            store.list_hydrated_sessions(&query).await.unwrap()[0].0.id,
            id
        );
    }
    query.tree_scope = SessionTreeScope::SubagentTree {
        tree_root_session_id: "member".into(),
    };
    assert_eq!(store.count_session_records(&query).await.unwrap(), 0);
    for id in ["member", "child", "pending"] {
        assert!(store.get_session_record(id).await.unwrap().is_none());
        assert!(store.load_hydrated_session(id).await.unwrap().is_none());
        assert!(store.get_workspace_user_id(id).await.unwrap().is_none());
        assert!(store.ensure_execution_session(id).await.is_err());
        assert!(!store
            .set_session_metadata(id, Some(true), None)
            .await
            .unwrap());
        assert!(!store.delete_session_record(id).await.unwrap());
        assert!(!store.delete_session_tree(id).await.unwrap());
        assert!(!store.discard_unstarted_session(id).await.unwrap());
        assert!(store
            .insert_session_record(&record(id, "alice", None, None))
            .await
            .is_err());
    }
    assert_eq!(
        store
            .automation_store()
            .list_binding("alice", None)
            .await
            .unwrap()
            .as_deref(),
        Some("first")
    );
    assert!(store
        .automation_store()
        .validate_bindings("alice", &["member".into()])
        .await
        .is_err());
}
