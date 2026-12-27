use super::*;
use talos_store::test_fixtures::{confirmed_member, start, swarm_plan};
use talos_types::swarm::{BoardPageRequest, BoardPostRequest};

fn coordinator() -> RoleScope {
    RoleScope {
        account_id: "alice".into(),
        computer_id: "computer".into(),
        session_id: "source".into(),
        generation: 0,
        turn_id: "turn".into(),
        task_id: "task".into(),
        revision: Revision {
            objective_revision: 1,
            plan_revision: 1,
        },
        role: Role::Coordinator,
    }
}

fn post(scope: &RoleScope) -> BoardRequest {
    BoardRequest::Post(BoardPostRequest {
        client_request_id: "request".into(),
        expected_revision: scope.revision.clone(),
        body: "Ready".into(),
    })
}

#[tokio::test]
async fn authorization_precedes_replay_and_provider_selection() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("execution.sqlite");
    let store = Arc::new(SqliteExecutionStore::open(&path).await.unwrap());
    start(&store, "source", None, 1).await;
    let service = SwarmService::new(store.clone());
    let source = coordinator();
    service.create(&source, "Verify").await.unwrap();
    let (source, member) =
        confirmed_member(&store, source, "research", AgentProviderKind::Pi).await;
    let forged = RoleScope {
        session_id: "source".into(),
        ..member.clone()
    };
    assert!(service.admit(forged).await.is_err());
    let mut execution = service.admit(member.clone()).await.unwrap();
    execution
        .verify_provider(AgentProviderKind::Pi)
        .await
        .unwrap();
    assert!(execution
        .verify_provider(AgentProviderKind::Kernel)
        .await
        .is_err());
    let BoardReply::Success(receipt) = execution.handle(post(&member)).await else {
        panic!()
    };
    assert_eq!(receipt.posts[0].sender, "member/research");
    assert!(execution.propose("forged", swarm_plan()).await.is_err());
    execution.revoke();
    assert!(execution
        .verify_provider(AgentProviderKind::Pi)
        .await
        .is_err());
    assert!(matches!(
        execution.handle(post(&member)).await,
        BoardReply::Error(_)
    ));
    let other = service.admit(member.clone()).await.unwrap();
    let BoardReply::Success(retry) = other.handle(post(&member)).await else {
        panic!()
    };
    assert_eq!(receipt, retry);
    service.revoke_member(&source, &member).await.unwrap();
    assert!(other.verify_provider(AgentProviderKind::Pi).await.is_err());
    assert!(matches!(
        other.handle(post(&member)).await,
        BoardReply::Error(_)
    ));
    assert!(service.admit(member).await.is_err());
    let current = service.admit(source).await.unwrap();
    let BoardReply::Success(page) = current
        .handle(BoardRequest::Read(BoardPageRequest::default()))
        .await
    else {
        panic!()
    };
    assert_eq!(page, receipt);
}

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
    let source = RoleScope {
        computer_id: talos_types::LOCAL_COMPUTER_ID.into(),
        ..coordinator()
    };
    service
        .create_http_session(&alice, &source.session_id)
        .await
        .unwrap();
    let binding = service
        .access
        .load_session_binding(&alice, &source.session_id)
        .await
        .unwrap();
    let mut context = service
        .sessions
        .build_agent_session_context(&binding)
        .await
        .unwrap();
    talos_store::test_fixtures::start_with_binding(&store, context.clone(), None, 1).await;
    let host = service.swarm().unwrap();
    host.create(&source, "Test control").await.unwrap();
    let turn = host.admit(source.clone()).await.unwrap();
    let mut invalid = swarm_plan();
    invalid.members.clear();
    assert!(turn.propose("invalid", invalid.clone()).await.is_err());
    let pending = turn.propose("propose", swarm_plan()).await.unwrap();
    assert_eq!(pending.status, TaskStatus::PendingConfirmation);
    assert!(pending.reservations.is_empty());
    assert!(matches!(
        turn.handle(post(&source)).await,
        BoardReply::Error(_)
    ));
    let mut command = PlanDecision {
        task_id: source.task_id.clone(),
        client_request_id: "decide".into(),
        expected_revision: pending.revision.clone(),
        action: OwnerAction::Edit(invalid),
    };
    assert!(service
        .decide_swarm_plan(&alice, &source.session_id, &command)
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
            .swarm_task(&actor, &source.session_id, &source.task_id)
            .await
            .is_err());
        assert!(service
            .decide_swarm_plan(&actor, &source.session_id, &command)
            .await
            .is_err());
        assert!(service
            .swarm_board_page(
                &actor,
                &source.session_id,
                &source.task_id,
                Default::default()
            )
            .await
            .is_err());
    }
    assert_eq!(
        service
            .swarm_task(&alice, &source.session_id, &source.task_id)
            .await
            .unwrap(),
        pending
    );
    let active = service
        .decide_swarm_plan(&alice, &source.session_id, &command)
        .await
        .unwrap();
    assert_eq!(active.status, TaskStatus::Active);
    assert_eq!(active.reservations.len(), 3);
    let owner = SwarmOwner {
        account_id: alice.user_id.clone(),
        computer_id: source.computer_id.clone(),
        session_id: source.session_id.clone(),
    };
    let private = host
        .provision(
            &owner,
            &source.task_id,
            &active.revision,
            &active.reservations[0],
            AgentProviderKind::Kernel,
        )
        .await
        .unwrap();
    assert!(service.get_session(&alice, &private).await.is_err());
    assert!(service
        .swarm_task(&alice, &private, &source.task_id)
        .await
        .is_err());
    assert_eq!(
        service
            .swarm_board_page(
                &alice,
                &source.session_id,
                &source.task_id,
                Default::default()
            )
            .await
            .unwrap()
            .latest_seq,
        0
    );

    // A waiting Harness Turn needs an explicit interrupt to settle.
    use talos_agent_api::{AgentEventPayload, AgentTurnRef};
    use talos_store::test_fixtures::{checkpoint, event};
    context.session_id = private.clone();
    let context = talos_store::test_fixtures::start_with_binding(&store, context, None, 1).await;
    let mut wait = event(
        2,
        AgentEventPayload::WaitingForInput(talos_agent_api::AgentPendingInput::Message {
            action_id: "wait".into(),
            prompt: "Continue?".into(),
        }),
    );
    wait.identity = AgentTurnRef::new(&private, "turn");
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
    let pending = service
        .decide_swarm_plan(&alice, &source.session_id, &command)
        .await
        .unwrap_err();
    assert!(pending.is_code(ErrorCode::RunCleanupUnconfirmed));
    let peer = service.turns.core.peer_id().unwrap();
    service
        .turns
        .core
        .seed_waiting_marker(&AgentTurnRef::new(&private, "turn"), &peer)
        .await
        .unwrap();
    let stop = service
        .decide_swarm_plan(&alice, &source.session_id, &command)
        .await
        .unwrap();
    assert_eq!(stop.status, TaskStatus::Cancelling);
    assert_eq!(
        service
            .swarm_task(&alice, &source.session_id, &source.task_id)
            .await
            .unwrap()
            .status,
        TaskStatus::Cancelled
    );
    assert_eq!(
        service
            .decide_swarm_plan(&alice, &source.session_id, &command)
            .await
            .unwrap(),
        stop
    );
}
