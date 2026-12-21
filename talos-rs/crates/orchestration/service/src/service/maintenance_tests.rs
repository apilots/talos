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
                .run_idle_worker_maintenance(session_id, move |_context| async move {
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
async fn idle_maintenance_skips_worker_activity_missing_from_the_server() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::WorkerStateActive).await;
    let id = "maintenance-worker-running";
    service
        .create_http_session(&Actor::regular("member-user"), id)
        .await
        .unwrap();
    assert_eq!(
        service
            .run_idle_worker_maintenance(id, |_| async { Ok(()) })
            .await
            .unwrap(),
        None
    );
}

async fn retention_target(storage: &SqliteStorage, id: &str) -> talos_store::node::NodeRecord {
    use talos_store::node::AgentNodeStore;
    talos_store::node::DatabaseAgentNodeStore::new(storage)
        .get(id)
        .await
        .unwrap()
        .unwrap()
}

fn profile_retention_request() -> agent_protocol::WorkerProfileRetentionRequest {
    agent_protocol::WorkerProfileRetentionRequest {
        completed_before_ms: i64::MAX,
        batch_size: 10,
        max_batches: 1,
    }
}

#[tokio::test]
async fn profile_retention_uses_local_maintenance_authority_without_granting_user_access() {
    let mut config = configured_test_config();
    config.talos.worker.runtime =
        Some(serde_json::from_value(serde_json::json!({ "kind": "DockerEngine" })).unwrap());
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        config,
        None,
        storage.clone(),
    )
    .await;
    service
        .nodes
        .server()
        .unwrap()
        .register_embedded(true)
        .await
        .unwrap();
    for actor in [Actor::auth_disabled(), Actor::regular("member-user")] {
        assert!(service
            .access
            .worker_environment(&actor, "embedded")
            .await
            .err()
            .unwrap()
            .is_code(talos_error::ErrorCode::PermissionDenied));
    }
    assert_eq!(
        service
            .retain_worker_profile(
                &retention_target(&storage, "embedded").await,
                profile_retention_request()
            )
            .await
            .unwrap(),
        Some(0)
    );
    service
        .nodes
        .server()
        .unwrap()
        .register_embedded(false)
        .await
        .unwrap();
    assert_eq!(
        service
            .retain_worker_profile(
                &retention_target(&storage, "embedded").await,
                profile_retention_request()
            )
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn profile_retention_skips_personal_and_unpublished_workers() {
    let directory = tempfile::tempdir().unwrap();
    let journal = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&directory.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let config = configured_test_config();
    let environment = Arc::new(
        talos_worker::manager::Manager::new(
            Arc::new(std::sync::RwLock::new(config.clone())),
            Some(directory.path().into()),
        )
        .with_execution_history(journal),
    );
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        config,
        Some(environment),
        storage.clone(),
    )
    .await;
    let actor = Actor::regular("member-user");
    for node_type in [
        talos_types::NodeType::Personal,
        talos_types::NodeType::Managed,
    ] {
        let created = service
            .nodes
            .create_node(
                &actor,
                crate::CreateNodeRequest {
                    display_name: format!("Retention {node_type:?}"),
                    endpoint: None,
                    owner_user_id: None,
                    credential_expires_at: chrono::Utc::now().timestamp() + 3600,
                },
            )
            .await
            .unwrap();
        let server = service.nodes.server().unwrap();
        let principal = server
            .authenticate_registration(&agent_protocol::NodeAuth {
                node_id: created.node.node_id.clone(),
                token: created.credential.token,
            })
            .await
            .unwrap();
        let registration = server
            .register(
                &principal,
                agent_protocol::RegisterParams {
                    node_type,
                    system_info: None,
                    deployments: vec![agent_protocol::Deployment {
                        agent_id: "default".into(),
                    }],
                },
            )
            .await
            .unwrap();
        assert_eq!(
            service
                .retain_worker_profile(
                    &retention_target(&storage, &created.node.node_id).await,
                    profile_retention_request()
                )
                .await
                .unwrap(),
            None
        );
        let auth = agent_protocol::NodeAuth {
            node_id: created.node.node_id.clone(),
            token: registration.lease_token,
        };
        server
            .mark_registration_published(
                &auth,
                Arc::new(|| Box::pin(async {})),
                Arc::new(|_| Box::pin(async { Ok(()) })),
            )
            .await
            .unwrap();
        assert_eq!(
            service
                .retain_worker_profile(
                    &retention_target(&storage, &created.node.node_id).await,
                    profile_retention_request()
                )
                .await
                .unwrap(),
            (node_type == talos_types::NodeType::Managed).then_some(0)
        );
    }
}
