use super::*;
use crate::agent::subagent::SubagentService;
use talos_agent::test_support::{
    interrupt_params, open_journal, run_params, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use talos_agent_api::AgentEventPayload;
use talos_tools::AgentControl;
use talos_types::*;

async fn running_parent(
    mode: FakeMode,
    max_active: u32,
) -> (
    tempfile::TempDir,
    Arc<WorkerRpcHost>,
    Arc<dyn agent_protocol::AgentHarness>,
    AgentCaller,
    SubagentService,
) {
    let home = tempfile::tempdir().unwrap();
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()))
        .with_workspace_definition(talos_config::WorkspaceDefinition::new(
            "workspace-1",
            "/tmp",
        ));
    config.agent.subagent_admission.max_depth = 2.try_into().unwrap();
    config.agent.subagent_admission.max_active_turns = max_active.try_into().unwrap();
    let store = open_journal(home.path()).await;
    let provider = FakeProvider::new(mode);
    let harness = talos_agent::create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        store.clone(),
        Default::default(),
    );
    let waiting = talos_agent::create_agent_harness(
        "waiting".into(),
        FakeProvider::new(FakeMode::Waiting),
        store.clone(),
        Default::default(),
    );
    let execution = WorkerExecution::new(
        "embedded".into(),
        Arc::new(std::sync::RwLock::new(config)),
        vec![(TEST_AGENT_ID.into(), harness), ("waiting".into(), waiting)],
    )
    .with_execution_store(store.clone());
    let auth = NodeAuth {
        node_id: "embedded".into(),
        token: "test-only".into(),
    };
    execution.install_local_auth(&auth).unwrap();
    let host = Arc::new(WorkerRpcHost {
        execution,
        resources: None,
        binder: Arc::new(|_, _, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        finished: CancellationToken::new(),
    });
    let client = host
        .execution
        .local_harness(
            TEST_AGENT_ID.into(),
            auth.clone(),
            uuid::Uuid::new_v4().to_string(),
            host.local_resources(),
        )
        .unwrap();
    let caller = AgentCaller {
        agent_id: TEST_AGENT_ID.into(),
        session_id: "root".into(),
        turn_id: "parent".into(),
    };
    let parent = run_params(caller.turn_ref(), "p");
    let service = SubagentService {
        session: parent.context.session.clone(),
        store: store.clone(),
        execution: Some((Arc::downgrade(&host), auth)),
    };
    let run = client.start(parent).await.unwrap();
    run.admission.permit.consume().await.unwrap();
    (home, host, client, caller, service)
}

#[tokio::test]
async fn child_controls_steer_once_and_interrupt_only_the_selected_turn() {
    let (_home, _host, client, caller, service) = running_parent(FakeMode::Input, 20).await;
    let store = service.store.clone();
    let target = AgentTarget::canonical("/root/child".parse().unwrap());
    let params = |id: &str| {
        let mut params = run_params(AgentTurnRef::new("child", id), id);
        params.context.tree_identity = SessionTreeIdentity::Subagent {
            tree_root_session_id: "root".into(),
            path: "/root/child".parse().unwrap(),
            parent: caller.turn_ref(),
        };
        params
    };
    let mut first = client.start(params("first")).await.unwrap();
    first.admission.permit.consume().await.unwrap();
    let send = SendSubagentMessageRequest {
        caller: caller.clone(),
        target: target.clone(),
        message: "steer".into(),
    };
    let mut stale = send.clone();
    stale.caller.turn_id = "stale".into();
    assert!(AgentControl::send_message(&service, stale)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    let accepted = AgentControl::send_message(&service, send).await.unwrap();
    assert_eq!(accepted.turn, AgentTurnRef::new("child", "first"));
    while first.events.recv().await.is_some() {}
    first.settlement.recv().await.unwrap();
    let page = client
        .read_session_events(agent_protocol::AgentSessionEventsParams {
            session: params("first").context.session,
            after_cursor: None,
            limit: 64,
        })
        .await
        .unwrap();
    assert!(!page.has_more);
    let events: Vec<_> = page.events.into_iter().map(|item| item.event).collect();
    assert_eq!(events, store.turn_events(&accepted.turn).await.unwrap());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.payload, AgentEventPayload::TurnStarted(_)))
            .count(),
        1
    );
    let messages = events.iter().filter(|e| {
        matches!(&e.payload, AgentEventPayload::MessageCompleted(m) if m.message_id.starts_with("msg_"))
    });
    assert_eq!(messages.count(), 1);
    let mut next = params("next");
    next.context.history_cursor = Some(
        store
            .execution_state(&store.session_scope("child").await.unwrap().unwrap())
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    let next = client.start(next).await.unwrap();
    next.admission.permit.consume().await.unwrap();
    assert!(client
        .submit_input(talos_agent::test_support::input_params(
            &accepted.turn,
            "late"
        ))
        .await
        .is_err());
    let _ = client.interrupt(interrupt_params(accepted.turn)).await;
    assert_eq!(
        store
            .active_turn_state("child")
            .await
            .unwrap()
            .unwrap()
            .0
            .turn_id,
        "next"
    );
    let outcome = AgentControl::interrupt(
        &service,
        InterruptSubagentRequest {
            caller: caller.clone(),
            target,
        },
    )
    .await
    .unwrap()
    .outcome;
    assert!(matches!(outcome,SubagentOutcome::Interrupted{turn_id} if turn_id=="next"));
    client
        .interrupt(interrupt_params(caller.turn_ref()))
        .await
        .unwrap();
}

fn spawn_request(caller: &AgentCaller, name: &str) -> SpawnSubagentRequest {
    SpawnSubagentRequest {
        caller: caller.clone(),
        task_name: name.into(),
        prompt: "Review".into(),
        model_selection: None,
    }
}

async fn interrupt_child(
    service: &SubagentService,
    caller: &AgentCaller,
    child: &SubagentRef,
) -> SubagentSnapshot {
    AgentControl::interrupt(
        service,
        InterruptSubagentRequest {
            caller: caller.clone(),
            target: AgentTarget::canonical(child.path.clone()),
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn child_spawn_reuses_the_bound_session_and_follow_up_excludes_competitors() {
    let (_home, _host, client, caller, service) = running_parent(FakeMode::Input, 20).await;
    let request = spawn_request(&caller, "review");
    let mut invalid = request.clone();
    invalid.prompt = "x".repeat(32 * 1024 + 1);
    assert!(AgentControl::spawn(&service, invalid).await.is_err());
    let mut invalid = request.clone();
    invalid.model_selection = Some(ModelSelection::without_reasoning(ModelRef {
        provider: "test".into(),
        id: "unknown".into(),
    }));
    assert!(AgentControl::spawn(&service, invalid).await.is_err());
    let mut wrong = request.clone();
    wrong.caller.agent_id = "untrusted".into();
    assert!(AgentControl::spawn(&service, wrong).await.is_err());
    let first = AgentControl::spawn(&service, request.clone())
        .await
        .unwrap();
    assert_eq!(first.agent_id, caller.agent_id);
    assert_eq!(first.subagent.parent, caller.turn_ref());
    assert_eq!(first.subagent.path.as_str(), "/root/review");
    assert!(AgentControl::spawn(&service, request.clone())
        .await
        .is_err());
    let page = _host
        .execution
        .session_subagents(
            &service.execution.as_ref().unwrap().1,
            service.session.clone(),
            SessionSubagentsRequest {
                session_id: caller.session_id.clone(),
                cursor: None,
                limit: Some(1),
            },
        )
        .await
        .unwrap();
    assert_eq!(page.children.len(), 1);
    assert_eq!(page.children[0].subagent, first.subagent);
    assert_eq!(page.page.data[0].subagent, first.subagent);
    assert!(page.children[0].created_at > 0);
    assert!(page.children[0].last_activity >= page.children[0].created_at);
    let target = AgentTarget::canonical(first.subagent.path.clone());
    let follow = FollowUpSubagentRequest {
        caller: caller.clone(),
        target: target.clone(),
        prompt: "Continue".into(),
    };
    assert!(AgentControl::follow_up(&service, follow.clone())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ActiveTurnRunning));
    let sent = AgentControl::send_message(
        &service,
        SendSubagentMessageRequest {
            caller: caller.clone(),
            target,
            message: "finish".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(sent.turn, first.turn);
    let scope = service
        .store
        .session_scope(&first.subagent.session_id)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !_host
            .execution
            .durable_state(&scope)
            .await
            .unwrap()
            .handoff_ready
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (a, b) = tokio::join!(
        AgentControl::follow_up(&service, follow.clone()),
        AgentControl::follow_up(&service, follow)
    );
    assert_ne!(a.is_ok(), b.is_ok());
    let next = a.or(b).unwrap();
    assert_eq!(next.subagent, first.subagent);
    assert!(
        matches!(next.outcome,SubagentOutcome::Running{turn_id} if turn_id!=first.turn.turn_id)
    );
    interrupt_child(&service, &caller, &first.subagent).await;
    client
        .interrupt(interrupt_params(caller.turn_ref()))
        .await
        .unwrap();
    assert!(
        AgentControl::spawn(&service, spawn_request(&caller, "stale"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn child_admission_is_atomic_per_tree_and_releases_at_settlement() {
    let (_home, _host, client, caller, service) = running_parent(FakeMode::Input, 1).await;
    let (a, b) = tokio::join!(
        AgentControl::spawn(&service, spawn_request(&caller, "a")),
        AgentControl::spawn(&service, spawn_request(&caller, "b"))
    );
    let (started, rejected, retry) = match (a, b) {
        (Ok(child), Err(error)) => (child, error, "b"),
        (Err(error), Ok(child)) => (child, error, "a"),
        pair => panic!("expected a single admission: {pair:?}"),
    };
    assert!(rejected.is_code(talos_error::ErrorCode::SessionBudgetExceeded));
    assert_eq!(
        AgentControl::list(
            &service,
            ListSubagentsRequest {
                caller: caller.clone()
            }
        )
        .await
        .unwrap()
        .children
        .len(),
        1
    );
    interrupt_child(&service, &caller, &started.subagent).await;
    let second = AgentControl::spawn(&service, spawn_request(&caller, retry))
        .await
        .unwrap();
    interrupt_child(&service, &caller, &second.subagent).await;
    client
        .interrupt(interrupt_params(caller.turn_ref()))
        .await
        .unwrap();
}

#[tokio::test]
async fn child_spawn_supports_recursive_child_parent_and_enforces_depth() {
    let (_home, _host, client, caller, service) = running_parent(FakeMode::Input, 20).await;
    let first = AgentControl::spawn(&service, spawn_request(&caller, "review"))
        .await
        .unwrap();
    let nested = |child: &SubagentSpawnResult| AgentCaller {
        session_id: child.subagent.session_id.clone(),
        agent_id: child.agent_id.clone(),
        turn_id: child.turn.turn_id.clone(),
    };
    let nested_service = |scope| SubagentService {
        session: scope,
        ..service.clone()
    };
    let review = nested_service(
        service
            .store
            .session_scope(&first.subagent.session_id)
            .await
            .unwrap()
            .unwrap(),
    );
    let second = AgentControl::spawn(&review, spawn_request(&nested(&first), "analysis"))
        .await
        .unwrap();
    assert_eq!(second.subagent.parent, first.turn);
    assert_eq!(second.subagent.path.as_str(), "/root/review/analysis");
    let analysis = nested_service(
        service
            .store
            .session_scope(&second.subagent.session_id)
            .await
            .unwrap()
            .unwrap(),
    );
    assert!(
        AgentControl::spawn(&analysis, spawn_request(&nested(&second), "too_deep"))
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::SessionBudgetExceeded)
    );
    interrupt_child(&service, &caller, &second.subagent).await;
    interrupt_child(&service, &caller, &first.subagent).await;
    client
        .interrupt(interrupt_params(caller.turn_ref()))
        .await
        .unwrap();
}

#[tokio::test]
async fn child_input_admission_survives_provider_rejection() {
    let (_home, _host, client, caller, service) = running_parent(FakeMode::RejectInput, 20).await;
    let child = AgentControl::spawn(&service, spawn_request(&caller, "reject"))
        .await
        .unwrap();
    let target = AgentTarget::canonical(child.subagent.path);
    let result = AgentControl::send_message(
        &service,
        SendSubagentMessageRequest {
            caller: caller.clone(),
            target: target.clone(),
            message: "late".into(),
        },
    )
    .await
    .unwrap();
    assert!(result.accepted);
    let snapshot = AgentControl::wait(
        &service,
        WaitSubagentRequest {
            caller: caller.clone(),
            target,
            timeout_ms: 5000,
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(snapshot.outcome,SubagentOutcome::Failed{error,..} if error=="fake Provider rejected input")
    );
    client
        .interrupt(interrupt_params(caller.turn_ref()))
        .await
        .unwrap();
}

#[tokio::test]
async fn child_waiting_interrupt_clears_its_durable_continuation() {
    let (_home, host, client, caller, service) = running_parent(FakeMode::Input, 20).await;
    let (_, auth) = service.execution.as_ref().unwrap();
    let peer = host
        .execution
        .active_caller_peer(&service.session, &caller)
        .unwrap();
    let waiting = host
        .execution
        .local_harness("waiting".into(), auth.clone(), peer, host.local_resources())
        .unwrap();
    let mut params = run_params(AgentTurnRef::new("waiting-child", "wait"), "w");
    params.context.session.agent_id = "waiting".into();
    let child = SubagentRef {
        session_id: "waiting-child".into(),
        path: "/root/wait".parse().unwrap(),
        parent: caller.turn_ref(),
    };
    params.context.tree_identity = SessionTreeIdentity::Subagent {
        tree_root_session_id: caller.session_id.clone(),
        parent: caller.turn_ref(),
        path: child.path.clone(),
    };
    let mut run = waiting.start(params).await.unwrap();
    run.admission.permit.consume().await.unwrap();
    while run.events.recv().await.is_some() {}
    run.settlement.recv().await.unwrap();
    let snapshot = interrupt_child(&service, &caller, &child).await;
    assert!(matches!(
        snapshot.outcome,
        SubagentOutcome::Interrupted { .. }
    ));
    assert!(service
        .store
        .active_turn_state(&child.session_id)
        .await
        .unwrap()
        .is_none());
    client
        .interrupt(interrupt_params(caller.turn_ref()))
        .await
        .unwrap();
}
