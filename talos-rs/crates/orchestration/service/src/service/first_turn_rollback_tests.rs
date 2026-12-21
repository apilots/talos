use super::*;

#[tokio::test]
async fn first_turn_idempotency_conflict_does_not_leave_session_record() {
    let (service, store, journal) = test_application_with_worker(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let session = "session-idempotency-conflict";
    let first = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(session, "different request"),
            Some("conflict-key".to_string()),
        )
        .await
        .unwrap();
    let identity = AgentTurnRef::new(session, &first.turn_id);
    tokio::time::timeout(Duration::from_secs(5), async {
        while journal.settlement(&identity).await.unwrap().is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    service
        .turns
        .reconcile_worker_events(session)
        .await
        .unwrap();
    service
        .turns
        .settle_product_before_destruction(session)
        .await
        .unwrap();
    assert!(store.delete_session_record(session).await.unwrap());

    let result = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(session, "hello"),
            Some("conflict-key".to_string()),
        )
        .await;

    assert!(result
        .as_ref()
        .is_err_and(|error| error.is_code(talos_error::ErrorCode::IdempotencyConflict)));
    assert_session_creation_rolled_back(&service, &store, session).await;
}

async fn sleeping_computer() -> (
    TalosService,
    Arc<DatabaseSessionStore>,
    Actor,
    Arc<SqliteStorage>,
) {
    use talos_store::node::{
        AgentNodeStore, DatabaseAgentNodeStore, ManagedWorkerDesired, ManagedWorkerRecord,
        ManagedWorkerStep,
    };
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, sessions) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let actor = Actor::regular("member-user").with_user_type(talos_auth::UserType::Max);
    let nodes = DatabaseAgentNodeStore::new(&storage);
    nodes
        .reserve_managed_worker(&ManagedWorkerRecord {
            instance_id: "project-wake-instance".into(),
            owner_user_id: actor.user_id.clone(),
            node_id: "sleeping".into(),
            conversation_session_id: "talo-conversation".into(),
            short_id: "01234567".into(),
            image: "fixture".into(),
            revision: 1,
            generation: 1,
            desired: ManagedWorkerDesired::IdleSleep,
            operation: None,
            step: ManagedWorkerStep::Stable,
            home_ready: true,
            last_activity_at: 1,
            operation_at: 1,
            error: None,
        })
        .await
        .unwrap();
    sqlx::query("UPDATE agent_nodes SET product_owner='server' WHERE node_id='sleeping'")
        .execute(storage.pool())
        .await
        .unwrap();
    (service, sessions, actor, storage)
}

#[tokio::test]
async fn configuration_reads_require_managed_admission_before_worker_lookup() {
    use talos_types::{ConfigGetRequest, ConfigPath};
    let (service, _, actor, _) = sleeping_computer().await;
    // Without a managed runtime, only the admission path reports this error.
    let expected = service
        .nodes
        .acquire_managed_worker(&actor, "sleeping")
        .await
        .unwrap_err();
    assert!(expected.is_code(talos_error::ErrorCode::ServiceUnavailable));
    for path in [
        ConfigPath::Llm,
        ConfigPath::WebSearch,
        ConfigPath::SessionMessageSendPolicy,
        ConfigPath::AgentProviders,
    ] {
        let error = service
            .get_config(
                &actor,
                ConfigGetRequest {
                    node_id: Some("sleeping".into()),
                    path,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), expected.to_string());
    }
}

#[tokio::test]
async fn new_turn_validates_projects_before_waking_their_computer() {
    use talos_store::node::{AgentNodeStore, DatabaseAgentNodeStore, ManagedWorkerDesired};
    let (service, sessions, actor, storage) = sleeping_computer().await;
    let nodes = DatabaseAgentNodeStore::new(&storage);
    let projects = StorageProjectStore::new(storage.clone()).await.unwrap();
    let directory = tempfile::tempdir().unwrap();
    let foreign = projects
        .create_project_on_node("Foreign", directory.path(), "other", "embedded")
        .await
        .unwrap();
    let mismatch = projects
        .create_project_on_node("Mismatch", directory.path(), &actor.user_id, "embedded")
        .await
        .unwrap();
    let bound = projects
        .create_project_on_node("Bound", directory.path(), &actor.user_id, "sleeping")
        .await
        .unwrap();
    for (index, project, expected) in [
        (0, "missing", talos_error::ErrorCode::ResourceNotFound),
        (
            1,
            foreign.project_id.as_str(),
            talos_error::ErrorCode::ResourceNotFound,
        ),
        (
            2,
            mismatch.project_id.as_str(),
            talos_error::ErrorCode::InvalidRequest,
        ),
    ] {
        let id = format!("invalid-project-{index}");
        let mut request = start_turn_request(&id, "must not wake");
        request.node_id = Some("sleeping".into());
        request.project_id = Some(project.into());
        let error = service
            .start_turn(&actor, request_source(), request, None)
            .await
            .unwrap_err();
        assert!(error.is_code(expected), "{error:?}");
        assert!(sessions.get_session_record(&id).await.unwrap().is_none());
    }
    // No runtime is installed: reaching the wake boundary must fail before placement.
    // Omitting nodeId still addresses the Project's Computer rather than embedded.
    let mut request = start_turn_request("project-without-node", "wake the bound computer");
    request.project_id = Some(bound.project_id);
    request.node_id = None;
    let error = service
        .start_turn(&actor, request_source(), request, None)
        .await
        .unwrap_err();
    assert!(
        error.is_code(talos_error::ErrorCode::ServiceUnavailable),
        "{error:?}"
    );
    assert!(sessions
        .get_session_record("project-without-node")
        .await
        .unwrap()
        .is_none());
    let unchanged = nodes.managed_worker(&actor.user_id).await.unwrap().unwrap();
    assert!(unchanged.desired == ManagedWorkerDesired::IdleSleep);
    assert_eq!(unchanged.generation, 1);
}

#[tokio::test]
async fn concurrent_first_send_replays_the_original_admission() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    let submit = || {
        service.start_turn(
            &actor,
            request_source(),
            start_turn_request("concurrent-first", "hello"),
            Some("same-request".into()),
        )
    };
    let (one, two) = tokio::join!(submit(), submit());
    let accepted = one.unwrap();
    assert_eq!(two.unwrap(), accepted);
    assert_eq!(submit().await.unwrap(), accepted);
}
