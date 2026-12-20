use super::*;
use crate::execution::test_fixtures::{checkpoint, command, event, session};
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentExecutionSettlement, AgentRunIntent, AgentRunParams,
    AgentSessionContext,
};
use talos_agent_api::{
    AgentEventPayload, AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
    AgentTurnStarted,
};
use talos_types::{ModelSelection, SessionTreeIdentity};

async fn start(
    store: &WorkerExecutionStore,
    name: &str,
    project: Option<&str>,
    at: i64,
) -> AgentSessionContext {
    let binding = AgentSessionContext {
        session_id: name.into(),
        ..session()
    };
    let AgentExecutionCommand::Input { mut params } = command() else {
        unreachable!()
    };
    params.input.created_at = at;
    let run = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: binding.clone(),
                turn_id: "turn".into(),
                project_id: project.map(str::to_owned),
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection::without_reasoning(talos_types::ModelRef {
                    provider: "test".into(),
                    id: "test".into(),
                }),
                permission_mode: None,
            },
            input: params.input,
            intent: AgentRunIntent::Start,
        }),
    };
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = AgentTurnRef::new(name, "turn");
    started.occurred_at = at;
    store
        .admit(&binding, &run, vec![started], &checkpoint(1))
        .await
        .unwrap();
    binding
}

#[tokio::test]
async fn display_pages_use_worker_activity_before_the_cursor_and_limit() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    let mut query = agent_protocol::SessionDisplayQuery {
        limit: 1,
        ..Default::default()
    };
    for (id, time) in [("a", 10), ("b", 20), ("c", 20)] {
        let session = start(&store, id, None, time).await;
        query.bindings.push(agent_protocol::SessionListKey {
            session_id: session.session_id,
            agent_id: session.agent_id,
            baseline: 1,
            generation: 0,
        });
    }
    for (id, time) in [("b", 20000), ("c", 20000), ("a", 10000)] {
        let page = store
            .list_session_displays("alice", query.clone())
            .await
            .unwrap();
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].session_id, id);
        query.after_id = id.into();
        query.after_activity = time;
    }
    assert!(store
        .list_session_displays("alice", query)
        .await
        .unwrap()
        .rows
        .is_empty());
}

#[tokio::test]
async fn agent_pages_follow_conversation_activity_and_user_scope() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    let mut query = agent_protocol::CatalogQuery {
        limit: 1,
        search: "writer".into(),
        ..Default::default()
    };
    let mut definitions = Vec::new();
    for (id, created_at) in [("agent", 1), ("beta", 2)] {
        let conversation_session_id = Some(id.to_owned());
        query.bindings.push(agent_protocol::CatalogBinding {
            agent_id: id.into(),
            conversation_session_id: conversation_session_id.clone(),
            created_at,
        });
        definitions.push(agent_protocol::AgentDefinitionObservation {
            conversation_session_id,
            agent_id: id.into(),
            name: format!("Writer {id}"),
            enabled: true,
            provider_kind: talos_types::AgentProviderKind::Kernel,
            provider_available: true,
            definition_revision: 1,
            system: false,
        });
    }
    let page = store
        .list_agent_catalog("alice", query.clone(), definitions.clone())
        .await
        .unwrap();
    assert_eq!(
        page.entries[0].definition.as_ref().unwrap().agent_id,
        "beta"
    );
    let binding = start(&store, "agent", None, 5).await;
    let page = store
        .list_agent_catalog("alice", query.clone(), definitions.clone())
        .await
        .unwrap();
    assert_eq!(
        page.entries[0].definition.as_ref().unwrap().agent_id,
        "agent"
    );
    assert_eq!(page.entries[0].activity, Some(5000));
    let other = store
        .list_agent_catalog("bob", query.clone(), definitions.clone())
        .await
        .unwrap();
    assert_eq!(
        other.entries[0].definition.as_ref().unwrap().agent_id,
        "beta"
    );
    query.after_activity = Some(5000);
    query.after_agent = "agent".into();
    for (node_order, expected) in [(-1, "beta"), (0, "beta"), (1, "agent")] {
        query.node_order = node_order;
        let second = store
            .list_agent_catalog("alice", query.clone(), definitions.clone())
            .await
            .unwrap();
        assert_eq!(
            second.entries[0].definition.as_ref().unwrap().agent_id,
            expected
        );
    }
    query.after_activity = None;
    let mut done = event(
        2,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    done.identity = AgentTurnRef::new("agent", "turn");
    done.occurred_at = 10;
    store
        .append(
            &binding,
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
        .session_display(
            "alice",
            agent_protocol::SessionDisplayRequest {
                session_id: "agent".into(),
                agent_id: "agent".into(),
                pinned: Some(true),
                initial_statistics: Some(agent_protocol::SessionStatistics {
                    created_at: 1,
                    last_activity: 5000,
                    message_count: 2,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let before = chrono::Utc::now().timestamp_millis() as u64;
    store.clear(&binding, 0).await.unwrap();
    let cleared = store
        .list_agent_catalog("alice", query.clone(), definitions.clone())
        .await
        .unwrap();
    let display = store
        .session_display(
            "alice",
            agent_protocol::SessionDisplayRequest {
                session_id: "agent".into(),
                agent_id: "agent".into(),
                generation: 1,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let stats = display.statistics.unwrap();
    assert_eq!((stats.created_at, stats.message_count), (1, 0));
    let activity = stats.last_activity;
    assert!(activity >= before);
    assert_eq!(cleared.entries[0].activity, Some(activity));
    store.retire(&binding).await.unwrap();
    let retired = store
        .list_agent_catalog("alice", query.clone(), definitions.clone())
        .await
        .unwrap();
    assert_eq!(
        retired.entries[0].definition.as_ref().unwrap().agent_id,
        "beta"
    );
    query.search = "unknown".into();
    assert!(store
        .list_agent_catalog("alice", query, definitions)
        .await
        .unwrap()
        .entries
        .is_empty());
}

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
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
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
    let path = dir.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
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
    store
        .fork_session_history(&source, &fork, "turn", async { Ok(()) })
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET binding_json=json_remove(binding_json, '$._execution_scope') WHERE session_id='fork'")
        .execute(&store.pool).await.unwrap();
    let mut query = project_query();
    query.scope.session_id = Some("fork".into());
    let fork_page = store.list_primary_sessions(&query).await.unwrap();
    assert_eq!(fork_page.entries[0].last_activity, 10);
    store.clear(&source, 0).await.unwrap();
    store.clear(&fork, 0).await.unwrap();
    store.clear(&source, 1).await.unwrap();
    store.pool.close().await;
    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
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
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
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
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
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
