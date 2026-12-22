//! Product ownership and durable admission use the existing execution fixture.
use super::*;

#[tokio::test]
async fn send_policy_never_falls_back_to_server_config_for_an_inaccessible_computer() {
    use talos_types::{
        ConfigGetRequest, ConfigPath, ConfigUpdateRequest, ConfigValue, SessionMessageSendPolicy,
    };

    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let node_id = service
        .nodes
        .seed_remote_node_for_test(&Actor::regular("owner"), "Private Computer", None, false)
        .await
        .unwrap();
    for (actor, node) in [
        (Actor::regular("other"), node_id),
        (
            Actor::regular("admin").with_role(talos_auth::UserRole::Admin),
            "missing-computer".into(),
        ),
    ] {
        let read = service
            .get_config(
                &actor,
                ConfigGetRequest {
                    node_id: Some(node.clone()),
                    path: ConfigPath::SessionMessageSendPolicy,
                },
            )
            .await
            .unwrap_err();
        let write = service
            .update_config(
                &actor,
                ConfigUpdateRequest {
                    node_id: Some(node),
                    value: ConfigValue::SessionMessageSendPolicy(SessionMessageSendPolicy::Steer),
                },
            )
            .await
            .unwrap_err();
        for error in [read, write] {
            assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
        }
    }
}

#[tokio::test]
async fn product_ownership_rejects_personal_worker_without_relay_scope() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, store) = test_application_with_remote_worker(storage).await;
    let actor = Actor::regular("member-user");
    let created_node_id = service
        .nodes
        .seed_remote_node_for_test(
            &actor,
            "Personal Computer",
            Some(talos_types::NodeType::Personal),
            false,
        )
        .await
        .unwrap();
    let mut request = create_session_params("personal-without-relay", request_source(), None);
    request.node_id = Some(created_node_id.clone());
    let error = service.create_session(&actor, request).await.unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::PermissionDenied));
    assert!(store
        .get_session_record("personal-without-relay")
        .await
        .unwrap()
        .is_none());
    let mut request = start_turn_request("personal-turn-without-relay", "hello");
    request.node_id = Some(created_node_id.clone());
    assert!(service
        .start_turn(&actor, request_source(), request, None)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    assert!(store
        .get_session_record("personal-turn-without-relay")
        .await
        .unwrap()
        .is_none());
    let session = service
        .create_http_session(&actor, "wrong-product-binding")
        .await
        .unwrap();
    let cancellation = talos_types::SessionActivityParams {
        session_id: session.id.clone(),
        action: talos_types::SessionActivityAction::CancelWork {
            kind: talos_types::AgentWorkKind::Terminal,
            id: "task-1".into(),
        },
    };
    assert!(service
        .session_activity(&Actor::regular("other-owner"), cancellation)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    let mut record = service
        .sessions
        .load_record(&session.id)
        .await
        .unwrap()
        .unwrap();
    record.id = "persisted-personal-binding".into();
    assert!(service
        .access
        .worker_environment(&actor, &created_node_id)
        .await
        .err()
        .unwrap()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    assert!(service
        .access
        .desktop_environment(&actor, &created_node_id)
        .await
        .is_ok());
    assert!(service
        .access
        .desktop_environment(&Actor::regular("other-owner"), &created_node_id)
        .await
        .is_err());
    record.execution_node_id = created_node_id;
    store.insert_session_record(&record).await.unwrap();
    assert!(service
        .get_session(&actor, &record.id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    assert!(service
        .session_activity(
            &actor,
            talos_types::SessionActivityParams {
                session_id: record.id.clone(),
                action: talos_types::SessionActivityAction::NativeHistory,
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    assert!(service
        .sessions
        .ensure_execution_product_binding(&record)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn permanently_removed_cloud_worker_blocks_detail_reads_but_permits_cleanup() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, store) = test_application_with_remote_worker(storage.clone()).await;
    let actor = Actor::regular("member-user");
    let node_id = service
        .nodes
        .seed_remote_node_for_test(
            &actor,
            "Removed Cloud Worker",
            Some(talos_types::NodeType::Managed),
            true,
        )
        .await
        .unwrap();
    let mut request = create_session_params("retained-cloud-history", request_source(), None);
    request.node_id = Some(node_id.clone());
    let session = service.create_session(&actor, request).await.unwrap();
    sqlx::query("INSERT INTO projects(project_id,user_id,execution_node_id,state) VALUES('removed-project',?,?,'active')")
        .bind(&actor.user_id).bind(&node_id).execute(storage.pool()).await.unwrap();
    service
        .nodes
        .delete_remote_node_for_test(&actor, &node_id)
        .await
        .unwrap();
    assert!(service
        .get_session(&actor, &session.id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(service
        .get_session_history(
            &actor,
            talos_types::SessionHistoryRequest {
                passive: false,
                sort: None,
                session_id: session.id.clone(),
                cursor: None,
                limit: Some(20)
            }
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(service
        .recover_timeline(
            &actor,
            talos_types::RecoverTimelineRequest {
                session_id: session.id.clone(),
                after_event_id: None,
                replay_limit: Some(20)
            }
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(service
        .patch_project(
            &Actor::regular("other"),
            "removed-project",
            talos_types::ProjectPatch {
                name: Some("Hijacked".into()),
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(service
        .delete_project(&Actor::regular("other"), "removed-project")
        .await
        .is_err());
    service
        .delete_project(&actor, "removed-project")
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM projects WHERE project_id='removed-project'"
        )
        .fetch_one(storage.pool())
        .await
        .unwrap(),
        0
    );
    assert!(service.delete_session(&actor, &session.id).await.unwrap());
    assert!(store
        .get_session_record(&session.id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn newly_created_session_keeps_accepted_worker_after_lost_confirmation() {
    let (service, product, journal) = test_application_with_worker(
        TestAgentExecution::fixture(TestAgentExecutionMode::LostAcceptedConfirmation),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let request = start_turn_request("new-session-lost-ack", "keep executing");
    let error = service
        .start_turn(
            &actor,
            request_source(),
            request.clone(),
            Some("stable-request".into()),
        )
        .await
        .unwrap_err();
    assert!(agent_protocol::AgentAdmissionUnconfirmed::contains(&error));
    assert!(product
        .get_session_record(&request.session_id)
        .await
        .unwrap()
        .is_some());
    let scope = journal
        .session_scope(&request.session_id)
        .await
        .unwrap()
        .unwrap();
    let original = journal
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .active_turn
        .unwrap();
    service
        .turns
        .reconcile_worker_events(&request.session_id)
        .await
        .unwrap();
    let replay = service
        .start_turn(
            &actor,
            request_source(),
            request,
            Some("stable-request".into()),
        )
        .await
        .unwrap();
    assert_eq!(replay.turn_id, original.turn_id);
    assert_eq!(
        journal
            .execution_state(&scope)
            .await
            .unwrap()
            .unwrap()
            .active_turn
            .unwrap(),
        original
    );
    assert!(journal
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .active_turn
        .is_some());
}
