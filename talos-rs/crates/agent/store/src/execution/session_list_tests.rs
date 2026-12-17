use super::*;
use crate::execution::test_fixtures::{checkpoint, command, event};
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentExecutionSettlement, AgentInputParams,
    AgentRunIntent, AgentRunParams, AgentSessionContext,
};
use talos_agent_api::{
    AgentEventPayload, AgentMessage, AgentMessageRole, AgentMessageStatus, AgentRunMetrics,
    AgentStopReason, AgentTurnCompleted, AgentTurnRef, AgentTurnStarted,
};
use talos_config::EffectiveWorkspace;
use talos_types::{AgentPath, ModelSelection, SessionTreeIdentity};

fn session_ctx(session_id: &str, user_id: &str, workspace_id: &str) -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        agent_id: "agent-1".into(),
        session_id: session_id.into(),
        workspace: EffectiveWorkspace {
            workspace_id: workspace_id.into(),
            user_id: user_id.into(),
            root: "/tmp/worker".into(),
        },
    }
}

fn run_command(
    session: &AgentSessionContext,
    turn_id: &str,
    project_id: Option<&str>,
    tree_identity: SessionTreeIdentity,
) -> AgentExecutionCommand {
    AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context: AgentContext {
                tree_identity,
                history_cursor: None,
                session: session.clone(),
                turn_id: turn_id.into(),
                project_id: project_id.map(str::to_string),
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection::without_reasoning(talos_types::ModelRef {
                    provider: "test".into(),
                    id: "test".into(),
                }),
                permission_mode: None,
            },
            input: AgentMessage {
                message_id: format!("msg-{turn_id}"),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 1,
                completed_at: Some(1),
            },
            intent: AgentRunIntent::Start,
        }),
    }
}

async fn admit_run(
    store: &WorkerExecutionStore,
    session: &AgentSessionContext,
    turn_id: &str,
    project_id: Option<&str>,
    tree_identity: SessionTreeIdentity,
    occurred_at: i64,
    finish: bool,
) {
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = AgentTurnRef::new(&session.session_id, turn_id);
    started.occurred_at = occurred_at;
    let cmd = run_command(session, turn_id, project_id, tree_identity);
    store
        .admit(session, &cmd, vec![started], &checkpoint(1))
        .await
        .unwrap();
    if finish {
        let mut done = event(
            2,
            AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            }),
        );
        done.identity = AgentTurnRef::new(&session.session_id, turn_id);
        done.occurred_at = occurred_at;
        store
            .append(
                session,
                vec![done],
                &checkpoint(2),
                Some(AgentExecutionSettlement::Finished {
                    memory_usage: vec![],
                    metrics: AgentRunMetrics::default(),
                }),
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn filters_primary_nonretired_and_known_scope_before_pagination() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();

    // Out-of-scope / excluded rows with higher sort keys so they precede target rows.
    let other_user = session_ctx("other-user", "bob", "ws-1");
    admit_run(
        &store,
        &other_user,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        100,
        true,
    )
    .await;

    let other_ws = session_ctx("other-ws", "alice", "ws-2");
    admit_run(
        &store,
        &other_ws,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        99,
        true,
    )
    .await;

    let other_proj = session_ctx("other-proj", "alice", "ws-1");
    admit_run(
        &store,
        &other_proj,
        "t1",
        Some("proj-2"),
        SessionTreeIdentity::Primary,
        98,
        true,
    )
    .await;

    let no_proj = session_ctx("no-proj", "alice", "ws-1");
    admit_run(
        &store,
        &no_proj,
        "t1",
        None,
        SessionTreeIdentity::Primary,
        97,
        true,
    )
    .await;

    let child = session_ctx("child-1", "alice", "ws-1");
    admit_run(
        &store,
        &child,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("s-a", "t1"),
            tree_root_session_id: "s-a".into(),
            path: AgentPath::root().join("sub").unwrap(),
        },
        96,
        false,
    )
    .await;

    let retired = session_ctx("retired-1", "alice", "ws-1");
    admit_run(
        &store,
        &retired,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        95,
        true,
    )
    .await;
    store.retire(&retired).await.unwrap();

    // Unknown-scope row (admitted with Input only, no AgentContext).
    let unknown = session_ctx("session", "alice", "ws-1");
    store
        .admit(
            &unknown,
            &command(),
            vec![event(
                1,
                AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            )],
            &checkpoint(1),
        )
        .await
        .unwrap();

    // Visible rows, including two with equal sort keys.
    let s_b = session_ctx("s-b", "alice", "ws-1");
    admit_run(
        &store,
        &s_b,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        50,
        false,
    )
    .await;

    let s_a = session_ctx("s-a", "alice", "ws-1");
    admit_run(
        &store,
        &s_a,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        50,
        true,
    )
    .await;

    let s_c = session_ctx("s-c", "alice", "ws-1");
    admit_run(
        &store,
        &s_c,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        40,
        true,
    )
    .await;

    let scope = WorkerSessionScope {
        user_id: "alice".into(),
        workspace_id: "ws-1".into(),
        project_id: Some("proj-1".into()),
    };

    let p1 = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: scope.clone(),
            after: None,
            limit: 1,
        })
        .await
        .unwrap();
    assert!(p1.has_more);
    assert_eq!(
        p1.entries,
        vec![WorkerPrimarySessionEntry {
            session_id: "s-a".into(),
            has_active_turn: false,
            last_activity: 50,
        }]
    );

    let p2 = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: scope.clone(),
            after: Some(WorkerSessionPageCursor {
                last_activity: p1.entries[0].last_activity,
                session_id: p1.entries[0].session_id.clone(),
            }),
            limit: 1,
        })
        .await
        .unwrap();
    assert!(p2.has_more);
    assert_eq!(
        p2.entries,
        vec![WorkerPrimarySessionEntry {
            session_id: "s-b".into(),
            has_active_turn: true,
            last_activity: 50,
        }]
    );

    let p3 = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: scope.clone(),
            after: Some(WorkerSessionPageCursor {
                last_activity: p2.entries[0].last_activity,
                session_id: p2.entries[0].session_id.clone(),
            }),
            limit: 1,
        })
        .await
        .unwrap();
    assert!(!p3.has_more);
    assert_eq!(
        p3.entries,
        vec![WorkerPrimarySessionEntry {
            session_id: "s-c".into(),
            has_active_turn: false,
            last_activity: 40,
        }]
    );

    // Non-project caller sees only known no-project sessions, never proj-1 or unknown.
    let no_proj_page = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: "alice".into(),
                workspace_id: "ws-1".into(),
                project_id: None,
            },
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        no_proj_page
            .entries
            .iter()
            .map(|e| e.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["no-proj"]
    );
}

#[tokio::test]
async fn preserves_scope_across_restart_clear_and_fork() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&db_path).await.unwrap();

    let source = session_ctx("source", "alice", "ws-1");
    admit_run(
        &store,
        &source,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        10,
        true,
    )
    .await;

    let forked = session_ctx("forked", "alice", "ws-1");
    store
        .fork_session_history(&source, &forked, "t1", async { Ok(()) })
        .await
        .unwrap();

    // Clear both histories and reopen the store.
    store.clear(&source, 0).await.unwrap();
    store.clear(&forked, 0).await.unwrap();
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&db_path).await.unwrap();
    let page = reopened
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: "alice".into(),
                workspace_id: "ws-1".into(),
                project_id: Some("proj-1".into()),
            },
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        page.entries
            .iter()
            .map(|e| (e.session_id.as_str(), e.has_active_turn))
            .collect::<Vec<_>>(),
        vec![("forked", false), ("source", false)]
    );

    // Other project never sees cleared or forked sessions.
    let wrong_proj = reopened
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: "alice".into(),
                workspace_id: "ws-1".into(),
                project_id: Some("proj-2".into()),
            },
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert!(wrong_proj.entries.is_empty());
}

fn input_command(session: &AgentSessionContext, turn_id: &str) -> AgentExecutionCommand {
    AgentExecutionCommand::Input {
        params: Box::new(AgentInputParams {
            command: None,
            agent_id: session.agent_id.clone(),
            identity: AgentTurnRef::new(&session.session_id, turn_id),
            input: AgentMessage {
                message_id: format!("input-{turn_id}"),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 1,
                completed_at: Some(1),
            },
        }),
    }
}

fn compaction_command(
    session: &AgentSessionContext,
    turn_id: &str,
    project_id: Option<&str>,
    tree_identity: SessionTreeIdentity,
) -> AgentExecutionCommand {
    AgentExecutionCommand::Compaction {
        context: Box::new(AgentContext {
            tree_identity,
            history_cursor: None,
            session: session.clone(),
            turn_id: turn_id.into(),
            project_id: project_id.map(str::to_string),
            working_directory: None,
            environment: None,
            model: None,
            model_selection: ModelSelection::without_reasoning(talos_types::ModelRef {
                provider: "test".into(),
                id: "test".into(),
            }),
            permission_mode: None,
        }),
    }
}

#[tokio::test]
async fn caller_session_info_tracks_active_turn_scope_and_retirement() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();

    assert!(store.caller_session_info("").await.unwrap().is_none());
    assert!(store
        .caller_session_info("missing")
        .await
        .unwrap()
        .is_none());

    let primary = session_ctx("primary-1", "alice", "ws-1");
    admit_run(
        &store,
        &primary,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        10,
        false,
    )
    .await;

    let active_info = store
        .caller_session_info("primary-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(active_info.binding, primary);
    assert_eq!(active_info.generation, 0);
    assert!(!active_info.retired);
    assert_eq!(active_info.active_turn_id.as_deref(), Some("t1"));
    assert!(active_info.scope_known);
    assert_eq!(
        active_info.tree_identity,
        Some(SessionTreeIdentity::Primary)
    );
    assert_eq!(active_info.project_id.as_deref(), Some("proj-1"));

    let mut done = event(
        2,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    done.identity = AgentTurnRef::new(&primary.session_id, "t1");
    done.occurred_at = 20;
    store
        .append(
            &primary,
            vec![done],
            &checkpoint(2),
            Some(AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();

    let settled_info = store
        .caller_session_info("primary-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settled_info.active_turn_id, None);
    assert!(!settled_info.retired);

    store.retire(&primary).await.unwrap();
    let retired_info = store
        .caller_session_info("primary-1")
        .await
        .unwrap()
        .unwrap();
    assert!(retired_info.retired);
    assert_eq!(retired_info.active_turn_id, None);

    // Input-only session has unknown scope.
    let input_only = session_ctx("input-only", "alice", "ws-1");
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = AgentTurnRef::new(&input_only.session_id, "t1");
    store
        .admit(
            &input_only,
            &input_command(&input_only, "t1"),
            vec![started],
            &checkpoint(1),
        )
        .await
        .unwrap();
    let unknown_info = store
        .caller_session_info("input-only")
        .await
        .unwrap()
        .unwrap();
    assert!(!unknown_info.scope_known);
    assert_eq!(unknown_info.tree_identity, None);
    assert_eq!(unknown_info.project_id, None);
    assert_eq!(unknown_info.active_turn_id.as_deref(), Some("t1"));
}

#[tokio::test]
async fn legacy_run_and_compaction_fallback_survives_clear_and_fork() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();

    // Legacy Run session (Primary, proj-1) with `_execution_scope` stripped.
    let legacy_run = session_ctx("legacy-run", "alice", "ws-1");
    admit_run(
        &store,
        &legacy_run,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        10,
        true,
    )
    .await;

    // Legacy Compaction session whose first admission is an Input, followed by Compaction.
    let legacy_compact = session_ctx("legacy-compact", "alice", "ws-1");
    let mut input_started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    input_started.identity = AgentTurnRef::new(&legacy_compact.session_id, "t0");
    store
        .admit(
            &legacy_compact,
            &input_command(&legacy_compact, "t0"),
            vec![input_started],
            &checkpoint(1),
        )
        .await
        .unwrap();
    let mut input_done = event(
        2,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    input_done.identity = AgentTurnRef::new(&legacy_compact.session_id, "t0");
    store
        .append(
            &legacy_compact,
            vec![input_done],
            &checkpoint(2),
            Some(AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
    let mut compact_started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    compact_started.identity = AgentTurnRef::new(&legacy_compact.session_id, "t1");
    store
        .admit(
            &legacy_compact,
            &compaction_command(
                &legacy_compact,
                "t1",
                Some("proj-1"),
                SessionTreeIdentity::Primary,
            ),
            vec![compact_started],
            &checkpoint(1),
        )
        .await
        .unwrap();

    // Legacy Subagent and legacy no-project Primary sessions.
    let legacy_sub = session_ctx("legacy-sub", "alice", "ws-1");
    admit_run(
        &store,
        &legacy_sub,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("legacy-run", "t1"),
            tree_root_session_id: "legacy-run".into(),
            path: AgentPath::root().join("sub").unwrap(),
        },
        99,
        true,
    )
    .await;

    let legacy_noproj = session_ctx("legacy-noproj", "alice", "ws-1");
    admit_run(
        &store,
        &legacy_noproj,
        "t1",
        None,
        SessionTreeIdentity::Primary,
        10,
        true,
    )
    .await;

    // Input-only session with no scoped admission must never match even for project_id = None.
    let input_only = session_ctx("input-only", "alice", "ws-1");
    let mut unknown_started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    unknown_started.identity = AgentTurnRef::new(&input_only.session_id, "t1");
    store
        .admit(
            &input_only,
            &input_command(&input_only, "t1"),
            vec![unknown_started],
            &checkpoint(1),
        )
        .await
        .unwrap();

    // Strip `_execution_scope` to simulate pre-PR1.1 rows.
    sqlx::query(
        "UPDATE sessions SET binding_json = json_remove(binding_json, '$._execution_scope')",
    )
    .execute(&store.pool)
    .await
    .unwrap();

    let proj_page = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: "alice".into(),
                workspace_id: "ws-1".into(),
                project_id: Some("proj-1".into()),
            },
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        proj_page
            .entries
            .iter()
            .map(|e| (e.session_id.as_str(), e.has_active_turn, e.last_activity))
            .collect::<Vec<_>>(),
        vec![("legacy-compact", true, 0), ("legacy-run", false, 0),]
    );

    let noproj_page = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: "alice".into(),
                workspace_id: "ws-1".into(),
                project_id: None,
            },
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        noproj_page
            .entries
            .iter()
            .map(|e| e.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["legacy-noproj"]
    );

    sqlx::query("UPDATE turn_admissions SET request_json = json_remove(request_json, '$.params.context.project_id') WHERE session_id = 'legacy-noproj'")
        .execute(&store.pool).await.unwrap();
    assert!(
        !store
            .caller_session_info("legacy-noproj")
            .await
            .unwrap()
            .unwrap()
            .scope_known
    );
    let unknown = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: "alice".into(),
                workspace_id: "ws-1".into(),
                project_id: None,
            },
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert!(unknown.entries.is_empty());

    // Forking a legacy session copies its resolved scope, and clearing a legacy session keeps its scope.
    let forked_legacy = session_ctx("forked-legacy", "alice", "ws-1");
    store
        .fork_session_history(&legacy_run, &forked_legacy, "t1", async { Ok(()) })
        .await
        .unwrap();
    store.clear(&legacy_run, 0).await.unwrap();

    let cleared_info = store
        .caller_session_info("legacy-run")
        .await
        .unwrap()
        .unwrap();
    assert!(cleared_info.scope_known);
    assert_eq!(
        cleared_info.tree_identity,
        Some(SessionTreeIdentity::Primary)
    );
    assert_eq!(cleared_info.project_id.as_deref(), Some("proj-1"));

    let after_clear = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: "alice".into(),
                workspace_id: "ws-1".into(),
                project_id: Some("proj-1".into()),
            },
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        after_clear
            .entries
            .iter()
            .map(|e| e.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["forked-legacy", "legacy-compact", "legacy-run"]
    );
}

#[tokio::test]
async fn streaming_append_does_not_update_last_activity_while_subsequent_admit_does() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();

    let s = session_ctx("s-1", "alice", "ws-1");
    admit_run(
        &store,
        &s,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        50,
        false,
    )
    .await;

    let mut done = event(
        2,
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    );
    done.identity = AgentTurnRef::new(&s.session_id, "t1");
    done.occurred_at = 999;
    store
        .append(
            &s,
            vec![done],
            &checkpoint(2),
            Some(AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();

    let scope = WorkerSessionScope {
        user_id: "alice".into(),
        workspace_id: "ws-1".into(),
        project_id: Some("proj-1".into()),
    };
    let page1 = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: scope.clone(),
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(page1.entries[0].last_activity, 50);

    admit_run(
        &store,
        &s,
        "t2",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        120,
        false,
    )
    .await;
    let page2 = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope,
            after: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(page2.entries[0].last_activity, 120);
}

#[tokio::test]
async fn list_primary_sessions_propagates_corrupt_json_errors() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();

    let s = session_ctx("corrupt-1", "alice", "ws-1");
    admit_run(
        &store,
        &s,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        10,
        true,
    )
    .await;

    sqlx::query("UPDATE sessions SET binding_json = '{not-json' WHERE session_id = 'corrupt-1'")
        .execute(&store.pool)
        .await
        .unwrap();

    let err = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: "alice".into(),
                workspace_id: "ws-1".into(),
                project_id: Some("proj-1".into()),
            },
            after: None,
            limit: 10,
        })
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
}
