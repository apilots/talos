use super::*;
use crate::execution::{connection_options, MIGRATOR};
use sqlx::{migrate::Migrator, Connection, Executor, SqliteConnection};

#[tokio::test]
async fn upgrade_from_automation_preserves_session_history_and_supports_delivery() {
    let (dir, store) = open_store().await;
    seed_primary(&store, "target", "agent", "seed", true).await;
    let turn = AgentTurnRef::new("target", "seed");
    let events = store.turn_events(&turn).await.unwrap();
    assert!(!events.is_empty());
    store.pool.close().await;

    // Construct the published 0011 database with a real Turn and its history files.
    let path = dir.path().join("copy.sqlite");
    let mut db = SqliteConnection::connect_with(&connection_options(&path).create_if_missing(true))
        .await
        .unwrap();
    Migrator {
        migrations: std::borrow::Cow::Owned(
            MIGRATOR
                .iter()
                .filter(|m| m.version <= 11)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    }
    .run_direct(&mut db)
    .await
    .unwrap();
    sqlx::query("ATTACH DATABASE ? AS source")
        .bind(dir.path().join("worker.sqlite").to_str().unwrap())
        .execute(&mut db)
        .await
        .unwrap();
    db.execute("INSERT INTO sessions SELECT * FROM source.sessions;
                INSERT INTO agent_events SELECT * FROM source.agent_events;
                INSERT INTO turn_admissions
                SELECT session_id, generation, turn_id, input_id, request_json, first_offset, last_offset,
                       activated_goal_json, loop_decision_json, accounted_tokens, goal_evidence
                FROM source.turn_admissions;").await.unwrap();
    db.close().await.unwrap();
    std::fs::rename(
        dir.path().join("worker.sqlite.history"),
        dir.path().join("copy.sqlite.history"),
    )
    .unwrap();

    let upgraded = WorkerExecutionStore::open(&path).await.unwrap();
    assert_eq!(upgraded.turn_events(&turn).await.unwrap(), events);
    assert_eq!(upgraded.turn_delivery_input(&turn).await.unwrap(), None);
    let request = client_text_req("alice", "new", "target", "body");
    let receipt = upgraded
        .reserve_delivery(&request, Default::default())
        .await
        .unwrap();
    assert_eq!(
        upgraded.replay_delivery(&request).await.unwrap(),
        Some(receipt)
    );
}
