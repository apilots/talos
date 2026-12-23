use super::*;

#[tokio::test]
async fn session_maintenance_excludes_turn_admission_until_it_finishes() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let service = Arc::new(service);
    let actor = Actor::regular("member-user");
    let session_id = "session-maintenance-admission";
    service
        .create_http_session(&actor, session_id)
        .await
        .expect("Session should exist before maintenance");

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let maintenance = {
        let service = service.clone();
        let entered = entered.clone();
        let release = release.clone();
        tokio::spawn(async move {
            service
                .run_idle_execution_maintenance(session_id, move |_context| async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(())
                })
                .await
        })
    };
    entered.notified().await;

    let error = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(session_id, "blocked while maintenance owns the Session"),
            None,
        )
        .await
        .expect_err("Turn admission must not overlap Session maintenance");
    assert!(error.is_code(talos_error::ErrorCode::ActiveTurnRunning));

    release.notify_one();
    assert_eq!(
        maintenance
            .await
            .expect("maintenance task")
            .expect("maintenance"),
        Some(())
    );
    service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(
                session_id,
                "admitted after maintenance releases the Session",
            ),
            None,
        )
        .await
        .expect("Harness admits the Turn after maintenance");
}

#[tokio::test]
async fn idle_maintenance_skips_execution_activity_missing_from_the_server() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::ExecutionStateActive).await;
    let id = "maintenance-execution-running";
    service
        .create_http_session(&Actor::regular("member-user"), id)
        .await
        .unwrap();
    assert_eq!(
        service
            .run_idle_execution_maintenance(id, |_| async { Ok(()) })
            .await
            .unwrap(),
        None
    );
}

async fn retention_target(storage: &SqliteStorage, id: &str) -> talos_store::node::NodeRecord {
    use talos_store::node::NodeStore;
    talos_store::node::SqliteNodeStore::new(storage)
        .get(id)
        .await
        .unwrap()
        .unwrap()
}

fn profile_retention_request() -> agent_protocol::ProfileRetentionRequest {
    agent_protocol::ProfileRetentionRequest {
        completed_before_ms: i64::MAX,
        batch_size: 10,
        max_batches: 1,
    }
}

#[tokio::test]
async fn profile_retention_runs_only_when_local_computer_is_enabled() {
    let config = configured_test_config();
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        config,
        None,
        storage.clone(),
    )
    .await;
    let node_store = service.nodes.store().unwrap();
    node_store
        .upsert_local(
            talos_types::NodeStatus::Enabled,
            chrono::Utc::now().timestamp(),
        )
        .await
        .unwrap();
    assert_eq!(
        service
            .retain_local_profile(
                &retention_target(&storage, talos_types::LOCAL_COMPUTER_ID).await,
                profile_retention_request()
            )
            .await
            .unwrap(),
        Some(0)
    );
    node_store
        .upsert_local(
            talos_types::NodeStatus::Disabled,
            chrono::Utc::now().timestamp(),
        )
        .await
        .unwrap();
    assert_eq!(
        service
            .retain_local_profile(
                &retention_target(&storage, talos_types::LOCAL_COMPUTER_ID).await,
                profile_retention_request()
            )
            .await
            .unwrap(),
        None
    );
}
