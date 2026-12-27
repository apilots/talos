use super::*;
use talos_store::test_fixtures::swarm_plan;
use talos_types::AgentProviderKind;

#[tokio::test]
async fn owner_controls_require_a_live_visible_source_and_a_valid_plan() {
    use crate::test_support::service_fixture::{
        configured_test_config, test_application_with_execution, TestAgentExecution,
        TestAgentExecutionMode,
    };
    use crate::Actor;
    use talos_types::swarm::TaskStatus;
    let (service, _, store) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config(),
    )
    .await;
    let alice = Actor::regular("alice");
    service
        .create_http_session(&alice, "session")
        .await
        .unwrap();
    let binding = service
        .access
        .load_session_binding(&alice, "session")
        .await
        .unwrap();
    let mut context = service
        .sessions
        .build_agent_session_context(&binding)
        .await
        .unwrap();
    talos_store::test_fixtures::start_with_binding(&store, context.clone(), None, 1).await;
    let owner = service.swarm_owner(&alice, "session").await.unwrap();
    let pending = store
        .start_swarm(&owner, "start", "Test control", &swarm_plan())
        .await
        .unwrap();
    let mut invalid = swarm_plan();
    invalid.members.clear();
    let mut command = PlanDecision {
        task_id: pending.task_id.clone(),
        client_request_id: "decide".into(),
        expected_revision: pending.revision.clone(),
        action: OwnerAction::Edit(invalid),
    };
    assert!(service
        .decide_swarm_plan(&alice, "session", &command)
        .await
        .is_err());
    command.action = OwnerAction::Confirm;
    for actor in [
        Actor::regular("bob"),
        alice.clone().with_auth_disabled(true),
        Actor {
            selected_computer: Some("foreign".into()),
            ..alice.clone()
        },
    ] {
        assert!(service
            .swarm_task(&actor, "session", &pending.task_id)
            .await
            .is_err());
        assert!(service
            .decide_swarm_plan(&actor, "session", &command)
            .await
            .is_err());
        assert!(service
            .swarm_board_page(&actor, "session", &pending.task_id, Default::default())
            .await
            .is_err());
    }
    assert_eq!(
        service
            .swarm_task(&alice, "session", &pending.task_id)
            .await
            .unwrap(),
        pending
    );
    // Control the admission boundary without racing the automatic dispatcher.
    let active = store.decide_swarm_plan(&owner, &command).await.unwrap();
    let target = active
        .reservations
        .iter()
        .find(|r| r.member_id == "research")
        .unwrap();
    let private = store
        .provision_swarm_member(
            &owner,
            &pending.task_id,
            &active.revision,
            target,
            AgentProviderKind::Kernel,
        )
        .await
        .unwrap();
    assert!(service.get_session(&alice, &private).await.is_err());
    assert!(service
        .swarm_task(&alice, &private, &pending.task_id)
        .await
        .is_err());
    assert_eq!(
        service
            .swarm_board_page(&alice, "session", &pending.task_id, Default::default())
            .await
            .unwrap()
            .latest_seq,
        0
    );

    // A waiting Harness Turn needs an explicit interrupt to settle.
    use talos_agent_api::{AgentEventPayload, AgentTurnRef};
    use talos_store::test_fixtures::{checkpoint, event};
    context.session_id = private.clone();
    talos_store::test_fixtures::admit_named_turn(&store, &context, None, 1, &target.assignment_id)
        .await
        .unwrap();
    let mut wait = event(
        2,
        AgentEventPayload::WaitingForInput(talos_agent_api::AgentPendingInput::Message {
            action_id: "wait".into(),
            prompt: "Continue?".into(),
        }),
    );
    wait.identity = AgentTurnRef::new(&private, &target.assignment_id);
    store
        .record_waiting_continuation(
            &context,
            &wait.identity,
            2,
            &talos_agent_api::AgentContinuationRef {
                opaque_id: "private".into(),
            },
        )
        .await
        .unwrap();
    store
        .append(
            &context,
            vec![wait],
            &checkpoint(2),
            Some(agent_protocol::AgentExecutionSettlement::WaitingForInput {
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    command.action = OwnerAction::Cancel;
    command.client_request_id = "cancel".into();
    // A missing Harness marker must keep cleanup pending. Restore the
    // waiting marker through the same fixture as ordinary Session interrupts.
    let error = service
        .decide_swarm_plan(&alice, "session", &command)
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::RunCleanupUnconfirmed));
    let peer = service.turns.core.peer_id().unwrap();
    service
        .turns
        .core
        .seed_waiting_marker(&AgentTurnRef::new(&private, &target.assignment_id), &peer)
        .await
        .unwrap();
    let stop = service
        .decide_swarm_plan(&alice, "session", &command)
        .await
        .unwrap();
    assert_eq!(stop.status, TaskStatus::Cancelling);
    assert_eq!(
        service
            .swarm_task(&alice, "session", &pending.task_id)
            .await
            .unwrap()
            .status,
        TaskStatus::Cancelled
    );
    assert_eq!(
        service
            .decide_swarm_plan(&alice, "session", &command)
            .await
            .unwrap(),
        stop
    );
}
