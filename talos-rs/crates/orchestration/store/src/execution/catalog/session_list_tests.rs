use super::*;
use crate::execution::test_fixtures::{checkpoint, event, session, start};
use agent_protocol::AgentExecutionSettlement;
use talos_agent_api::{
    AgentEventPayload, AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
};

fn project_query() -> SessionListQuery {
    SessionListQuery {
        scope: SessionScope {
            user_id: "alice".into(),
            session_id: None,
            title: None,
            project_id: Some("project".into()),
        },
        after: None,
        limit: 1,
    }
}

#[tokio::test]
async fn filters_before_paging_and_breaks_activity_ties_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    start(&store, "other", Some("other"), 100).await;
    start(&store, "unassigned", None, 99).await;
    start(&store, "b", Some("project"), 50).await;
    start(&store, "a", Some("project"), 50).await;
    start(&store, "c", Some("project"), 40).await;
    let mut query = project_query();
    for (id, activity, more) in [("a", 50, true), ("b", 50, true), ("c", 40, false)] {
        let page = store.list_primary_sessions(&query).await.unwrap();
        assert_eq!(page.has_more, more);
        assert_eq!(
            page.entries,
            [PrimarySessionEntry {
                session_id: id.into(),
                title: DEFAULT_SESSION_TITLE.into(),
                last_activity: activity,
                has_active_turn: true
            }]
        );
        query.after = Some(SessionPageCursor {
            last_activity: activity,
            session_id: id.into(),
        });
    }
    query.after = None;
    query.scope.session_id = Some("c".into());
    let page = store.list_primary_sessions(&query).await.unwrap();
    assert_eq!(page.entries[0].session_id, "c");
    assert!(!page.has_more);
    query.scope.session_id = Some("other".into());
    assert!(store
        .list_primary_sessions(&query)
        .await
        .unwrap()
        .entries
        .is_empty());
    // Legacy Sessions sort by admission time, not an all-zero timestamp.
    sqlx::query("UPDATE sessions SET binding_json=json_remove(binding_json, '$._execution_scope')")
        .execute(&store.pool)
        .await
        .unwrap();
    let mut query = project_query();
    query.scope.title = Some("untitled".into());
    let page = store.list_primary_sessions(&query).await.unwrap();
    assert_eq!(page.entries[0].last_activity, 50);
    assert!(page.has_more);
}

#[tokio::test]
async fn legacy_scope_survives_fork_clear_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("execution.sqlite");
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    let source = start(&store, "source", Some("project"), 10).await;
    let mut done = event(
        2,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    done.identity = AgentTurnRef::new("source", "turn");
    done.occurred_at = 20;
    store
        .append(
            &source,
            vec![done],
            &checkpoint(2),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
    store
        .save_session_title(
            &agent_protocol::AgentSessionTitleParams {
                session: source.clone(),
                identity: AgentTurnRef::new("source", "turn"),
                mode: agent_protocol::AgentSessionTitleMode::Generate,
            },
            &agent_protocol::AgentSessionTitleResult {
                outcome: agent_protocol::AgentSessionTitleOutcome::Generated {
                    title: "Build 中文%_".into(),
                },
                model_usage: None,
            },
        )
        .await
        .unwrap();
    let page = store.list_primary_sessions(&project_query()).await.unwrap();
    assert_eq!(page.entries[0].title, "Build 中文%_");
    let mut query = project_query();
    query.scope.session_id = Some("source".into());
    for (term, matches) in [
        ("iLD 中", true),
        ("文%_", true),
        ("B%d", false),
        ("Bu_ld", false),
    ] {
        query.scope.title = Some(term.into());
        let results = store.list_primary_sessions(&query).await.unwrap();
        assert_eq!(!results.entries.is_empty(), matches);
    }
    assert_eq!(page.entries[0].last_activity, 20);
    assert!(!page.entries[0].has_active_turn);

    // Simulate a binding written before execution scope was stored.
    sqlx::query(
        "UPDATE sessions SET binding_json = json_remove(binding_json, '$._execution_scope')",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    let fork = AgentSessionContext {
        session_id: "fork".into(),
        ..source.clone()
    };
    let crate::SessionFork::Prepared(prepared) = store
        .prepare_session_fork(&source, &fork, "turn")
        .await
        .unwrap()
    else {
        panic!("expected a fresh fork")
    };
    prepared.commit().await.unwrap();
    sqlx::query("UPDATE sessions SET binding_json=json_remove(binding_json, '$._execution_scope') WHERE session_key='fork'")
        .execute(&store.pool).await.unwrap();
    let mut query = project_query();
    query.scope.session_id = Some("fork".into());
    let fork_page = store.list_primary_sessions(&query).await.unwrap();
    assert_eq!(fork_page.entries[0].last_activity, 10);
    store.clear(&source, 0).await.unwrap();
    store.clear(&fork, 0).await.unwrap();
    store.clear(&source, 1).await.unwrap();
    store.pool.close().await;
    let reopened = SqliteExecutionStore::open(&path).await.unwrap();
    for (binding, generation) in [(&source, 2), (&fork, 1)] {
        let context = reopened
            .session_send_context(&binding.session_id, generation)
            .await
            .unwrap();
        assert_eq!(&context.session, binding);
        assert_eq!(context.project_id.as_deref(), Some("project"));
        assert!(context.turn_id.is_empty());
        assert!(context.history_cursor.is_none());
        assert!(reopened
            .session_send_context(&binding.session_id, 0)
            .await
            .is_err());
    }
    let mut query = project_query();
    query.limit = 10;
    let page = reopened.list_primary_sessions(&query).await.unwrap();
    assert!(page
        .entries
        .iter()
        .all(|entry| entry.title == DEFAULT_SESSION_TITLE));
    let mut ids = page
        .entries
        .iter()
        .map(|e| e.session_id.as_str())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    assert_eq!(ids, ["fork", "source"]);
    assert!(page.entries[0].last_activity >= page.entries[1].last_activity);
    query.scope.project_id = Some("other".into());
    assert!(reopened
        .list_primary_sessions(&query)
        .await
        .unwrap()
        .entries
        .is_empty());
}

#[tokio::test]
async fn corrupt_binding_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    start(&store, "corrupt", Some("project"), 10).await;
    sqlx::query("UPDATE sessions SET binding_json = '{not-json'")
        .execute(&store.pool)
        .await
        .unwrap();
    let err = store
        .list_primary_sessions(&project_query())
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
}

#[tokio::test]
async fn only_missing_sessions_can_be_initialized() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    assert_eq!(
        store
            .primary_session_state("session", "alice")
            .await
            .unwrap(),
        None
    );
    store.retire(&session()).await.unwrap();
    assert!(store
        .primary_session_state("session", "alice")
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));

    start(&store, "active", None, 1).await;
    assert!(store
        .primary_session_state("active", "bob")
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    sqlx::query("UPDATE turn_checkpoints SET waiting_sequence=last_sequence")
        .execute(&store.pool)
        .await
        .unwrap();
    let state = store
        .primary_session_state("active", "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        state.active_turn_state,
        Some(talos_agent_api::ActiveTurnState::WaitingForInput)
    );
}

#[tokio::test]
async fn memory_formation_state_uses_authorized_session_project_and_legacy_admission() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    let binding = start(&store, "s1", Some("project"), 50).await;
    let mut scope = talos_memory::MemoryScope {
        workspace_id: binding.workspace.workspace_id,
        user_id: binding.workspace.user_id,
        workspace_root: binding.workspace.root,
    };
    assert_eq!(
        store.memory_formation_state("s1", &scope).await.unwrap(),
        (0, Some("project".to_string()))
    );
    sqlx::query("UPDATE sessions SET binding_json=json_remove(binding_json, '$._execution_scope') WHERE session_key='s1'")
        .execute(&store.pool).await.unwrap();
    assert_eq!(
        store.memory_formation_state("s1", &scope).await.unwrap(),
        (0, Some("project".to_string()))
    );
    scope.user_id = "bob".into();
    assert!(store.memory_formation_state("s1", &scope).await.is_err());
}
