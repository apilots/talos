use super::*;
use crate::execution::test_fixtures::{checkpoint, event, start};
use agent_protocol::AgentExecutionSettlement;
use talos_agent_api::{
    AgentEventPayload, AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
};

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
async fn activity_uses_initial_display_only_when_no_execution_binding_exists() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    let session = crate::execution::test_fixtures::session();
    let keys = [("session", "agent", None)];
    let before = chrono::Utc::now().timestamp_millis() as u64;
    store.clear(&session, 0).await.unwrap();
    let cleared = WorkerExecutionStore::binding_activity(&store.pool, "alice", &keys)
        .await
        .unwrap()[0];
    assert!(cleared >= before);
    store.clear(&session, 0).await.unwrap();
    assert_eq!(
        WorkerExecutionStore::binding_activity(&store.pool, "alice", &keys)
            .await
            .unwrap(),
        [cleared]
    );
    store.retire(&session).await.unwrap();
    for id in ["new", "session"] {
        sqlx::query("INSERT INTO sessions(session_key,user_id,agent_id,generation,pinned,initial_statistics,registered) VALUES(?,'alice','agent',3,0,?,0) ON CONFLICT(session_key) DO NOTHING")
            .bind(id)
            .bind(
                encode_initial_statistics(&agent_protocol::SessionStatistics {
                    last_activity: 1234,
                    ..Default::default()
                })
                .unwrap(),
            )
            .execute(&store.pool).await.unwrap();
    }
    let ids = [
        ("new", "agent", None),
        ("new", "other", None),
        ("session", "agent", None),
    ];
    assert_eq!(
        WorkerExecutionStore::binding_activity(&store.pool, "alice", &ids)
            .await
            .unwrap(),
        [1234, 0, 0]
    );
    assert_eq!(
        WorkerExecutionStore::binding_activity(&store.pool, "bob", &ids)
            .await
            .unwrap(),
        [0, 0, 0]
    );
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
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let page = store
        .list_session_displays(
            "alice",
            agent_protocol::SessionDisplayQuery {
                bindings: vec![agent_protocol::SessionListKey {
                    session_id: "agent".into(),
                    agent_id: "agent".into(),
                    baseline: 1,
                }],
                limit: 1,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].display.as_ref(), Some(&display));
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
