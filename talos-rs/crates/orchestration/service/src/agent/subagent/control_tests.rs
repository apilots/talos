use super::*;
use crate::agent::subagent::SubagentService;
use crate::create_agent_harness;
use crate::turn_test_support::{
    input_params, interrupt_params, open_journal, run_params, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use talos_agent_api::AgentEventPayload;
use talos_tools::AgentControl;
use talos_types::*;

async fn running_parent(
    mode: FakeMode,
    max_active: u32,
) -> (
    tempfile::TempDir,
    Arc<ExecutionHost>,
    String,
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
    let provider = FakeProvider::new(mode).with_waiting_session("waiting-child");
    let harness = create_agent_harness(
        talos_types::AgentProviderKind::Kernel,
        Some(TEST_AGENT_ID),
        provider.clone(),
        store.clone(),
        Default::default(),
    );
    let execution = ExecutionEngine::new(
        talos_types::LOCAL_COMPUTER_ID.into(),
        Arc::new(std::sync::RwLock::new(config)),
        vec![(
            talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            harness,
        )],
    )
    .with_execution_store(store.clone());
    let finished = execution.stopped_token();
    let host = Arc::new(ExecutionHost {
        execution,
        resources: None,
        binder: Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        finished,
        kind: talos_error::SessionOwnerKind::Server,
    });
    let peer = uuid::Uuid::new_v4().to_string();
    let caller = AgentCaller {
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some(TEST_AGENT_ID.into()),
        session_id: "root".into(),
        turn_id: "parent".into(),
    };
    let parent = run_params(caller.turn_ref(), "p");
    let service = SubagentService {
        session: parent.context.session.clone(),
        store: store.clone(),
        execution: Some(Arc::downgrade(&host)),
    };
    let run = host
        .execution
        .start_turn(parent, &peer, &host.local_resources())
        .await
        .unwrap();
    run.admission.permit.consume().await.unwrap();
    (home, host, peer, caller, service)
}

#[tokio::test]
async fn child_controls_steer_once_and_interrupt_only_the_selected_turn() {
    let (_home, host, peer, caller, service) = running_parent(FakeMode::Input, 20).await;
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
    let mut first = host
        .execution
        .start_turn(params("first"), &peer, &host.local_resources())
        .await
        .unwrap();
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
    let page = host
        .execution
        .read_session_events_typed(agent_protocol::AgentSessionEventsParams {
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
    let next = host
        .execution
        .start_turn(next, &peer, &host.local_resources())
        .await
        .unwrap();
    next.admission.permit.consume().await.unwrap();
    assert!(host
        .execution
        .submit_turn_input(input_params(&accepted.turn, "late"), &peer)
        .await
        .is_err());
    let _ = host
        .execution
        .interrupt_turn(interrupt_params(accepted.turn), &peer)
        .await;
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
    stop_parent(&host, &peer, &caller).await;
}

async fn stop_parent(host: &ExecutionHost, peer: &str, caller: &AgentCaller) {
    host.execution
        .interrupt_turn(interrupt_params(caller.turn_ref()), peer)
        .await
        .unwrap();
}

async fn child_scope(
    service: &SubagentService,
    child: &SubagentRef,
) -> agent_protocol::AgentSessionContext {
    service
        .store
        .session_scope(&child.session_id)
        .await
        .unwrap()
        .unwrap()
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
    let (_home, _host, peer, caller, service) = running_parent(FakeMode::Input, 20).await;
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
    wrong.caller.bound_agent_id = Some("untrusted".into());
    assert!(AgentControl::spawn(&service, wrong).await.is_err());
    let first = AgentControl::spawn(&service, request.clone())
        .await
        .unwrap();
    assert_eq!(
        Some(first.agent_id.as_str()),
        caller.bound_agent_id.as_deref()
    );
    assert_eq!(first.subagent.parent, caller.turn_ref());
    assert_eq!(first.subagent.path.as_str(), "/root/review");
    assert!(AgentControl::spawn(&service, request.clone())
        .await
        .is_err());
    let page = _host
        .execution
        .session_subagents(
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
    let scope = child_scope(&service, &first.subagent).await;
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
    stop_parent(&_host, &peer, &caller).await;
    assert!(
        AgentControl::spawn(&service, spawn_request(&caller, "stale"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn child_admission_is_atomic_per_tree_and_releases_at_settlement() {
    let (_home, host, peer, caller, service) = running_parent(FakeMode::Input, 1).await;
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
    stop_parent(&host, &peer, &caller).await;
}

#[tokio::test]
async fn child_spawn_supports_recursive_child_parent_and_enforces_depth() {
    let (_home, host, peer, caller, service) = running_parent(FakeMode::Input, 20).await;
    let first = AgentControl::spawn(&service, spawn_request(&caller, "review"))
        .await
        .unwrap();
    let nested = |child: &SubagentSpawnResult| AgentCaller {
        session_id: child.subagent.session_id.clone(),
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some(child.agent_id.clone()),
        turn_id: child.turn.turn_id.clone(),
    };
    let nested_service = |scope| SubagentService {
        session: scope,
        ..service.clone()
    };
    let review = nested_service(child_scope(&service, &first.subagent).await);
    let second = AgentControl::spawn(&review, spawn_request(&nested(&first), "analysis"))
        .await
        .unwrap();
    assert_eq!(second.subagent.parent, first.turn);
    assert_eq!(second.subagent.path.as_str(), "/root/review/analysis");
    let analysis = nested_service(child_scope(&service, &second.subagent).await);
    assert!(
        AgentControl::spawn(&analysis, spawn_request(&nested(&second), "too_deep"))
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::SessionBudgetExceeded)
    );
    interrupt_child(&service, &caller, &second.subagent).await;
    interrupt_child(&service, &caller, &first.subagent).await;
    stop_parent(&host, &peer, &caller).await;
}

#[tokio::test]
async fn child_input_admission_survives_provider_rejection() {
    let (_home, host, peer, caller, service) = running_parent(FakeMode::RejectInput, 20).await;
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
    stop_parent(&host, &peer, &caller).await;
}

#[tokio::test]
async fn child_waiting_interrupt_clears_its_durable_continuation() {
    let (_home, host, parent_peer, caller, service) = running_parent(FakeMode::Input, 20).await;
    let peer = host
        .execution
        .active_caller_peer(&service.session, &caller)
        .unwrap();
    let mut params = run_params(AgentTurnRef::new("waiting-child", "wait"), "w");
    params.context.session.bound_agent_id = Some(TEST_AGENT_ID.into());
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
    let mut run = host
        .execution
        .start_turn(params, &peer, &host.local_resources())
        .await
        .unwrap();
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
    stop_parent(&host, &parent_peer, &caller).await;
}
