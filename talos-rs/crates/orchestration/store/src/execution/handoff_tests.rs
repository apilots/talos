use crate::execution::{encode, test_fixtures::session, tests::admitted_store};
use talos_agent_api::AgentTurnRef;

#[tokio::test]
async fn handoff_validates_unmapped_history_before_committing_public_positions() {
    let (_dir, store) = admitted_store().await;
    let original = store
        .turn_events(&AgentTurnRef::new("session", "turn"))
        .await
        .unwrap()
        .remove(0);
    let data = serde_json::json!({
        "generation":0,"agent":session().agent_id,"user":session().workspace.user_id,
        "rows":[{"id":23,"at":17,"turn":"turn","seq":1,
          "unmapped":{"occurredAt":original.occurred_at,"payload":encode(&original.payload).unwrap()}}]
    });
    let batch = agent_protocol::HandoffBatch {
        receipt: "receipt".into(),
        kind: "timeline".into(),
        resource_id: "session".into(),
        payload: data.to_string(),
    };
    let mut changed = data;
    changed["rows"][0]["unmapped"]["occurredAt"] = serde_json::json!(original.occurred_at + 1);
    let wrong = agent_protocol::HandoffBatch {
        payload: changed.to_string(),
        ..batch.clone()
    };
    assert!(store.import_handoff("alice", wrong.clone()).await.is_err());
    assert_eq!(
        store
            .import_handoff("alice", batch.clone())
            .await
            .unwrap()
            .receipt,
        "receipt"
    );
    assert!(store.import_handoff("alice", wrong).await.is_err());
    store.import_handoff("alice", batch).await.unwrap();
    let position: (i64, i64) =
        sqlx::query_as("SELECT event_seq,persisted_at FROM timeline WHERE session_id='session'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(position, (23, 17));
    let mut memory = agent_protocol::HandoffBatch {
        receipt: "memory".into(),
        kind: "memory".into(),
        resource_id: "session".into(),
        payload: serde_json::json!({"generation":0,"agent":"agent","user":"alice","memory":99})
            .to_string(),
    };
    assert!(store.import_handoff("alice", memory.clone()).await.is_err());
    memory.payload =
        serde_json::json!({"generation":0,"agent":"agent","user":"alice","memory":23}).to_string();
    store.import_handoff("alice", memory).await.unwrap();
    let offset: i64 = sqlx::query_scalar(
        "SELECT memory_processed_until FROM execution_sessions WHERE session_id='session'",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(offset, 1);
}

#[tokio::test]
async fn handoff_statistics_count_each_finished_turn_once_across_upgrade() {
    use crate::execution::test_fixtures::{checkpoint, command, event};
    use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement, SessionDisplayRequest};
    use talos_agent_api::{
        AgentEventPayload, AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnStarted,
    };

    let (_dir, store) = admitted_store().await;
    for (turn, tokens, messages, total) in [("turn", 7, 2, 7), ("next", 11, 4, 18)] {
        let mut input = command();
        let AgentExecutionCommand::Input { params } = &mut input else {
            unreachable!()
        };
        params.identity.turn_id = turn.into();
        params.input.turn_id = turn.into();
        params.input.message_id = format!("{turn}-message");
        let message = params.input.clone();
        let fact = |seq, payload| {
            let mut fact = event(seq, payload);
            fact.identity.turn_id = turn.into();
            fact
        };
        if turn == "next" {
            store
                .admit(
                    &session(),
                    &input,
                    vec![fact(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}))],
                    &checkpoint(1),
                )
                .await
                .unwrap();
        }
        let mut metrics = AgentRunMetrics::default();
        metrics.usage.total_tokens = tokens;
        store
            .append(
                &session(),
                vec![
                    fact(2, AgentEventPayload::MessageCompleted(message)),
                    fact(
                        3,
                        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                            stop_reason: AgentStopReason::EndTurn,
                        }),
                    ),
                ],
                &checkpoint(3),
                Some(AgentExecutionSettlement::Finished {
                    missing_registration: None,
                    memory_usage: vec![],
                    metrics: metrics.clone(),
                }),
            )
            .await
            .unwrap();
        if turn == "turn" {
            let usage = talos_types::SessionUsage {
                tokens: metrics.usage,
                context: None,
            };
            let batch = agent_protocol::HandoffBatch {
                receipt: "display".into(),
                kind: "session".into(),
                resource_id: "session".into(),
                payload: serde_json::json!({
                    "user": "alice", "agent": "agent", "generation": 0, "title": "Existing",
                    "pinned": 0, "conf": encode(&talos_types::SessionConf::default()).unwrap(),
                    "environment": "null", "usage": encode(&usage).unwrap(), "count": 2,
                    "created": 123, "activity": 456, "goals": [], "loops": []
                })
                .to_string(),
            };
            store.import_handoff("alice", batch).await.unwrap();
        }
        let statistics = store
            .session_display(
                "alice",
                SessionDisplayRequest {
                    session_id: "session".into(),
                    agent_id: "agent".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .statistics
            .unwrap();
        assert_eq!(statistics.created_at, 123);
        assert_eq!(statistics.message_count, messages);
        assert_eq!(statistics.tokens.unwrap().total_tokens, total);
        assert!(store.active_session_ids().await.unwrap().is_empty());
    }
}
