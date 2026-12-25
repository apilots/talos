use super::*;
use crate::computer::ExecutionHost;
use crate::test_support::turn::{
    input_params, interrupt_params, open_journal, run_params, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use crate::turns::create_agent_harness;
use crate::turns::subagent::SubagentService;
use talos_agent_api::AgentEventPayload;
use talos_error::ErrorCode;
use talos_tools::AgentControl;
use talos_types::*;

async fn running_parent(
    mode: FakeMode,
    max_active: u32,
) -> (
    tempfile::TempDir,
    Arc<ExecutionHost>,
    Arc<crate::turns::TurnService>,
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
    let harnesses = crate::agents::InstanceHarnesses::new(vec![(
        talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
        harness,
    )]);
    let config_lock = Arc::new(std::sync::RwLock::new(config.clone()));
    let environment = Arc::new(
        crate::computer::Manager::new(config_lock.clone(), Some(home.path().to_owned()))
            .with_execution_history(store.clone()),
    );
    let peer = uuid::Uuid::new_v4().to_string();
    let session_gate = crate::turns::SessionGate::new(home.path().join("execution-admission"));
    let binder: crate::turns::LocalResourceBinder =
        Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
    let host = Arc::new(ExecutionHost {
        attached: std::sync::atomic::AtomicBool::new(true),
        session_owner: talos_run_control::SessionOwner::new(
            home.path().join("session-locks"),
            talos_error::SessionOwnerKind::Server,
        ),
        session_gate: session_gate.clone(),
        environment: environment.clone(),
        binder: binder.clone(),
        resources: None,
        finished: tokio_util::sync::CancellationToken::new(),
        kind: talos_error::SessionOwnerKind::Server,
        scheduler_stop: tokio_util::sync::CancellationToken::new(),
        scheduler: std::sync::Mutex::new(None),
    });
    let attachment = crate::turns::ExecutionAttachment::default();
    let host_port: Arc<dyn crate::turns::LocalExecutionPort> = host.clone();
    attachment.attach_host(&host_port).unwrap();
    let capabilities = crate::turns::ExecutionCapabilities::live(
        crate::turns::JournalCapabilities {
            execution_store: store.clone(),
            config: config_lock,
            worktrees: Arc::new(crate::workspace::WorktreeService::new(
                store.clone(),
                home.path().to_owned(),
            )),
            session_gate,
            session_owner: host.session_owner(),
            environment,
            peer_id: peer.clone(),
        },
        harnesses,
        binder,
        crate::computer::runtime::model_router(
            Arc::new(std::sync::RwLock::new(talos_config::Config::default())),
            crate::computer::runtime::test_llm_provider_factory(),
        ),
        host.finished.clone(),
        host.clone(),
        attachment.clone(),
    );
    let storage = talos_store::in_memory_storage().await.unwrap();
    let session_store = Arc::new(
        talos_store::session::SqliteSessionStore::new(storage.clone())
            .await
            .unwrap(),
    );
    let project_store = Arc::new(
        talos_store::project::SqliteProjectStore::new(storage)
            .await
            .unwrap(),
    );
    let sessions = Arc::new(crate::sessions::SessionService::new(
        session_store.clone(),
        project_store,
        None,
        &capabilities,
    ));
    let events = Arc::new(crate::TimelineEventService::new(session_store));
    let turns = Arc::new(crate::turns::TurnService::new(
        capabilities,
        events,
        sessions,
        Default::default(),
    ));
    attachment.attach_turns(&turns).unwrap();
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
        execution: Some(attachment),
    };
    let id = parent.context.identity();
    let _parent_settlement = turns.start(id, async { Ok(parent) }).await.unwrap();
    (home, host, turns, peer, caller, service)
}

#[tokio::test]
async fn child_controls_steer_once_and_interrupt_only_the_selected_turn() {
    let (_home, _host, turns, peer, caller, service) = running_parent(FakeMode::Input, 20).await;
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
    let _first_settlement = turns
        .start(AgentTurnRef::new("child", "first"), async {
            Ok(params("first"))
        })
        .await
        .unwrap();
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
    let _ = _first_settlement.await.unwrap();
    let page = crate::turns::recovery::read_events_from(
        Some(&store),
        None,
        None,
        agent_protocol::AgentSessionEventsParams {
            session: params("first").context.session,
            after_cursor: None,
            limit: 64,
        },
    )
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
    let _next_settlement = turns
        .start(AgentTurnRef::new("child", "next"), async { Ok(next) })
        .await
        .unwrap();
    assert!(turns
        .submit_input(input_params(&accepted.turn, "late"))
        .await
        .is_err());
    let _ = turns.interrupt(interrupt_params(accepted.turn)).await;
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
    stop_parent(&turns, &peer, &caller).await;
}

async fn stop_parent(turns: &crate::turns::TurnService, _peer: &str, caller: &AgentCaller) {
    let mut params = interrupt_params(caller.turn_ref());
    params.provider_kind = caller.provider_kind;
    params.bound_agent_id = caller.bound_agent_id.clone();
    turns.interrupt(params).await.unwrap();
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
    let (_home, _host, turns, peer, caller, service) = running_parent(FakeMode::Input, 20).await;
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
    assert_eq!(first.provider_kind, caller.provider_kind);
    assert_eq!(first.bound_agent_id, caller.bound_agent_id);
    assert_eq!(first.subagent.parent, caller.turn_ref());
    assert_eq!(first.subagent.path.as_str(), "/root/review");
    assert!(AgentControl::spawn(&service, request.clone())
        .await
        .is_err());
    let page = turns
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
        while !turns
            .core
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
    stop_parent(&turns, &peer, &caller).await;
    assert!(
        AgentControl::spawn(&service, spawn_request(&caller, "stale"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn child_admission_is_atomic_per_tree_and_releases_at_settlement() {
    let (_home, _host, turns, peer, caller, service) = running_parent(FakeMode::Input, 1).await;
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
    stop_parent(&turns, &peer, &caller).await;
}

#[tokio::test]
async fn child_spawn_supports_recursive_child_parent_and_enforces_depth() {
    let (_home, _host, turns, peer, caller, service) = running_parent(FakeMode::Input, 20).await;
    let first = AgentControl::spawn(&service, spawn_request(&caller, "review"))
        .await
        .unwrap();
    let nested = |child: &SubagentSpawnResult| AgentCaller {
        session_id: child.subagent.session_id.clone(),
        provider_kind: child.provider_kind,
        bound_agent_id: child.bound_agent_id.clone(),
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
    stop_parent(&turns, &peer, &caller).await;
}

#[tokio::test]
async fn child_input_admission_survives_provider_rejection() {
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::RejectInput, 20).await;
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
    stop_parent(&turns, &peer, &caller).await;
}

#[tokio::test]
async fn child_waiting_interrupt_clears_its_durable_continuation() {
    let (_home, _host, turns, parent_peer, caller, service) =
        running_parent(FakeMode::Input, 20).await;
    let _peer = turns
        .core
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
    let wait_settlement = turns
        .start(AgentTurnRef::new("waiting-child", "wait"), async {
            Ok(params)
        })
        .await
        .unwrap();
    let _ = wait_settlement.await.unwrap();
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
    stop_parent(&turns, &parent_peer, &caller).await;
}

#[tokio::test]
async fn ordinary_kernel_session_subagent_omits_bound_agent_id_while_dedicated_retains_it() {
    // 1. Ordinary Kernel session (zero Agents: bound_agent_id = None).
    let home = tempfile::tempdir().unwrap();
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()))
        .with_workspace_definition(talos_config::WorkspaceDefinition::new(
            "workspace-1",
            "/tmp",
        ));
    config.agent.subagent_admission.max_depth = 2.try_into().unwrap();
    let store = open_journal(home.path()).await;
    let provider = FakeProvider::new(FakeMode::Input);
    let harness = create_agent_harness(
        AgentProviderKind::Kernel,
        None,
        provider.clone(),
        store.clone(),
        Default::default(),
    );
    let harnesses = crate::agents::InstanceHarnesses::new(vec![(
        talos_agent::ProviderInstanceKey::Shared(AgentProviderKind::Kernel),
        harness,
    )]);
    let config_lock = Arc::new(std::sync::RwLock::new(config.clone()));
    let environment = Arc::new(
        crate::computer::Manager::new(config_lock.clone(), Some(home.path().to_owned()))
            .with_execution_history(store.clone()),
    );
    let peer = uuid::Uuid::new_v4().to_string();
    let session_gate = crate::turns::SessionGate::new(home.path().join("execution-admission"));
    let binder: crate::turns::LocalResourceBinder =
        Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
    let host = Arc::new(ExecutionHost {
        attached: std::sync::atomic::AtomicBool::new(true),
        session_owner: talos_run_control::SessionOwner::new(
            home.path().join("session-locks"),
            talos_error::SessionOwnerKind::Server,
        ),
        session_gate: session_gate.clone(),
        environment: environment.clone(),
        binder: binder.clone(),
        resources: None,
        finished: tokio_util::sync::CancellationToken::new(),
        kind: talos_error::SessionOwnerKind::Server,
        scheduler_stop: tokio_util::sync::CancellationToken::new(),
        scheduler: std::sync::Mutex::new(None),
    });
    let attachment = crate::turns::ExecutionAttachment::default();
    let host_port: Arc<dyn crate::turns::LocalExecutionPort> = host.clone();
    attachment.attach_host(&host_port).unwrap();
    let capabilities = crate::turns::ExecutionCapabilities::live(
        crate::turns::JournalCapabilities {
            execution_store: store.clone(),
            config: config_lock,
            worktrees: Arc::new(crate::workspace::WorktreeService::new(
                store.clone(),
                home.path().to_owned(),
            )),
            session_gate,
            session_owner: host.session_owner(),
            environment,
            peer_id: peer.clone(),
        },
        harnesses,
        binder,
        crate::computer::runtime::model_router(
            Arc::new(std::sync::RwLock::new(talos_config::Config::default())),
            crate::computer::runtime::test_llm_provider_factory(),
        ),
        host.finished.clone(),
        host.clone(),
        attachment.clone(),
    );
    let storage = talos_store::in_memory_storage().await.unwrap();
    let session_store = Arc::new(
        talos_store::session::SqliteSessionStore::new(storage.clone())
            .await
            .unwrap(),
    );
    let project_store = Arc::new(
        talos_store::project::SqliteProjectStore::new(storage)
            .await
            .unwrap(),
    );
    let sessions = Arc::new(crate::sessions::SessionService::new(
        session_store.clone(),
        project_store,
        None,
        &capabilities,
    ));
    let events = Arc::new(crate::TimelineEventService::new(session_store));
    let turns = Arc::new(crate::turns::TurnService::new(
        capabilities,
        events,
        sessions,
        Default::default(),
    ));
    attachment.attach_turns(&turns).unwrap();

    let caller = AgentCaller {
        provider_kind: AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: "ordinary-root".into(),
        turn_id: "parent".into(),
    };
    let mut parent = run_params(caller.turn_ref(), "p");
    parent.context.session.bound_agent_id = None;
    let service = SubagentService {
        session: parent.context.session.clone(),
        store: store.clone(),
        execution: Some(attachment),
    };
    let _parent_settlement = turns
        .start(parent.context.identity(), async { Ok(parent) })
        .await
        .unwrap();

    let spawned = AgentControl::spawn(&service, spawn_request(&caller, "review"))
        .await
        .unwrap();
    assert_eq!(spawned.provider_kind, AgentProviderKind::Kernel);
    assert_eq!(spawned.bound_agent_id, None);
    let spawned_json = serde_json::to_value(&spawned).unwrap();
    assert_eq!(spawned_json["providerKind"], "kernel");
    assert!(spawned_json.get("boundAgentId").is_none());

    let sent = AgentControl::send_message(
        &service,
        SendSubagentMessageRequest {
            caller: caller.clone(),
            target: AgentTarget::canonical(spawned.subagent.path.clone()),
            message: "focus".into(),
        },
    )
    .await
    .unwrap();
    let sent_json = serde_json::to_value(&sent).unwrap();
    assert_eq!(sent_json["providerKind"], "kernel");
    assert!(sent_json.get("boundAgentId").is_none());

    let snapshot = interrupt_child(&service, &caller, &spawned.subagent).await;
    let snapshot_json = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(snapshot_json["providerKind"], "kernel");
    assert!(snapshot_json.get("boundAgentId").is_none());
    stop_parent(&turns, &peer, &caller).await;

    // 2. Dedicated Agent on Kernel retains its real root bound_agent_id on descendants.
    let (_d_home, _d_host, d_turns, d_peer, d_caller, d_service) =
        running_parent(FakeMode::Input, 20).await;
    let d_spawned = AgentControl::spawn(&d_service, spawn_request(&d_caller, "review"))
        .await
        .unwrap();
    let d_spawned_json = serde_json::to_value(&d_spawned).unwrap();
    assert_eq!(d_spawned_json["providerKind"], "kernel");
    assert_eq!(d_spawned_json["boundAgentId"], TEST_AGENT_ID);
    let d_snapshot = interrupt_child(&d_service, &d_caller, &d_spawned.subagent).await;
    let d_snapshot_json = serde_json::to_value(&d_snapshot).unwrap();
    assert_eq!(d_snapshot_json["providerKind"], "kernel");
    assert_eq!(d_snapshot_json["boundAgentId"], TEST_AGENT_ID);
    stop_parent(&d_turns, &d_peer, &d_caller).await;
}
