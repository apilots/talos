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
        "SELECT memory_processed_until FROM sessions WHERE session_id='session'",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(offset, 1);
}
