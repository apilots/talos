use crate::execution::test_fixtures::{checkpoint, event, session};
use crate::execution::tests::admitted_store;

#[tokio::test]
async fn authority_keeps_pending_effects_and_retries_the_same_receipt() {
    let (_dir, store) = admitted_store().await;
    store
        .session_display(
            "alice",
            agent_protocol::SessionDisplayRequest {
                session_id: "session".into(),
                agent_id: "agent".into(),
                settings: Some(Default::default()),
                initial_statistics: Some(Default::default()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    store
        .append(
            &session(),
            vec![event(
                2,
                talos_agent_api::AgentEventPayload::TurnCompleted(
                    talos_agent_api::AgentTurnCompleted {
                        stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                    },
                ),
            )],
            &checkpoint(2),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    let offset: i64 = sqlx::query_scalar("SELECT MAX(event_offset) FROM execution_events")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    let data = serde_json::json!({"user":"alice","agent":"agent","workspace":"workspace","generation":0,"fork":0,"delivered":offset,
        "pending":[{"generation":0,"offset":offset,"turn":"turn"}],"messages":[{"turn":"","messages":4}]});
    let batch = agent_protocol::HandoffBatch {
        receipt: "authority".into(),
        kind: "execution_authority".into(),
        resource_id: "session".into(),
        payload: data.to_string(),
    };
    for _ in 0..2 {
        store.import_handoff("alice", batch.clone()).await.unwrap();
    }
    let state: (i64, bool) = sqlx::query_as("SELECT s.delivered_offset,e.settled FROM sessions s JOIN execution_events e ON e.session_id=s.session_key WHERE e.event_offset=?")
        .bind(offset).fetch_one(&store.pool).await.unwrap();
    assert_eq!(state, (offset, false));
    let display = store
        .session_display(
            "alice",
            agent_protocol::SessionDisplayRequest {
                session_id: "session".into(),
                agent_id: "agent".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(display.statistics.unwrap().message_count, 4);
    assert!(store
        .clear(&session(), 0)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    store
        .session_timeline(
            "alice",
            agent_protocol::SessionTimelineRequest {
                session_id: "session".into(),
                agent_id: "agent".into(),
                delivery: true,
                settled_offset: Some(offset),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    store.clear(&session(), 0).await.unwrap();
    // An earlier generation can never recreate its cleared message baseline.
    store
        .import_handoff(
            "alice",
            agent_protocol::HandoffBatch {
                receipt: "late-authority".into(),
                ..batch
            },
        )
        .await
        .unwrap();
    let display = store
        .session_display(
            "alice",
            agent_protocol::SessionDisplayRequest {
                session_id: "session".into(),
                agent_id: "agent".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(display.statistics.unwrap().message_count, 0);
}
