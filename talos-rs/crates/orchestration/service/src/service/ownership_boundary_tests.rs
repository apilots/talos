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
        .seed_remote_node_for_test(&Actor::regular("owner"), "Private Computer", false)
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
async fn newly_created_session_keeps_accepted_execution_after_lost_confirmation() {
    let (service, product, journal) = test_application_with_execution(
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
        .reconcile_execution_events(&request.session_id)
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
