use crate::test_support::turn::{
    input_params, interrupt_params, noop_binder, open_journal, run_params, session_owner, FakeMode,
    FakeProvider, TEST_AGENT_ID,
};
use crate::turns::create_agent_harness;
use crate::turns::subagent::SubagentService;
use std::sync::Arc;
use std::time::Duration;
use talos_agent_api::{AgentEventPayload, AgentMessageBlockContent};
use talos_error::{ErrorCode, TalosError};
use talos_tools::AgentControl;
use talos_types::*;
use tokio::time::timeout;

async fn running_parent(
    mode: FakeMode,
    max_active: u32,
    bound_agent_id: Option<&str>,
) -> (
    tempfile::TempDir,
    (Arc<tokio_util::sync::DropGuard>, Box<dyn Send>),
    Arc<crate::turns::TurnService>,
    String,
    AgentCaller,
    SubagentService,
) {
    running_parent_with_history(mode, max_active, bound_agent_id, None).await
}

async fn running_parent_with_history(
    mode: FakeMode,
    max_active: u32,
    bound_agent_id: Option<&str>,
    history: Option<&str>,
) -> (
    tempfile::TempDir,
    (Arc<tokio_util::sync::DropGuard>, Box<dyn Send>),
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
        bound_agent_id,
        provider,
        store.clone(),
        Default::default(),
    );
    let harnesses = crate::agents::InstanceHarnesses::new(vec![(
        talos_agent::ProviderInstanceKey::for_session(AgentProviderKind::Kernel, bound_agent_id),
        harness,
    )]);
    let config_lock = Arc::new(std::sync::RwLock::new(config.clone()));
    let environment = Arc::new(crate::computer::Manager::new(
        config_lock.clone(),
        Some(home.path().to_owned()),
    ));
    let peer = uuid::Uuid::new_v4().to_string();
    let session_owner = session_owner(home.path());
    let session_gate = crate::turns::SessionGate::new(home.path().join("execution-admission"));
    let host = crate::turns::ExecutionAttachment::default();
    let lifetime = host.attach_host().unwrap();
    let capabilities = crate::turns::ExecutionCapabilities::live(
        crate::turns::JournalCapabilities {
            execution_store: store.clone(),
            config: config_lock,
            worktrees: Arc::new(crate::workspace::WorktreeService::new(
                store.clone(),
                home.path().to_owned(),
            )),
            session_gate,
            session_owner: session_owner.clone(),
            environment,
            peer_id: peer.clone(),
        },
        harnesses,
        noop_binder(),
        Arc::new(talos_llm_provider::ReloadableLlmProviderRouter::new(
            Arc::new(|_| Err(TalosError::internal("unused test router"))),
        )),
        lifetime.clone(),
        host.clone(),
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
    host.attach_turns(&turns).unwrap();
    let caller = AgentCaller {
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: bound_agent_id.map(str::to_owned),
        session_id: "root".into(),
        turn_id: "parent".into(),
    };
    let mut parent = run_params(caller.turn_ref(), "p");
    parent.context.session.bound_agent_id = caller.bound_agent_id.clone();
    if let Some(text) = history {
        parent
            .input
            .blocks
            .push(talos_agent_api::AgentMessageBlock {
                block_id: "parent-input".into(),
                status: talos_agent_api::AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                    text: text.into(),
                }),
                started_at: 1,
                completed_at: Some(1),
            });
    }
    let files = Arc::new(super::resources::tests::UnusedFiles);
    let guard = host
        .resources()
        .install(
            LOCAL_COMPUTER_ID,
            &parent.context.session,
            crate::turns::SessionResources {
                attachment_reader: files.clone(),
                tool_image_store: files,
                session_owner: None,
            },
        )
        .unwrap();
    let service = SubagentService {
        session: parent.context.session.clone(),
        store: store.clone(),
        execution: Some(Arc::new(host)),
    };
    let id = parent.context.identity();
    let _parent_settlement = turns
        .execution()
        .start(id, async { Ok(parent) })
        .await
        .unwrap();
    (home, (lifetime, guard), turns, peer, caller, service)
}

#[tokio::test]
async fn child_operation_pins_the_original_attachment_only_until_release() {
    let (_home, host, turns, peer, caller, service) =
        running_parent(FakeMode::Input, 20, Some(TEST_AGENT_ID)).await;
    let attachment = service.execution.as_ref().unwrap();
    let (_execution, binder) = attachment.active(&service.session).unwrap();
    let weak_turns = Arc::downgrade(&turns);
    let stopped = turns.core.stopped.clone();
    stop_parent(&turns, &peer, &caller).await;
    drop((host, turns));
    assert!(!stopped.is_cancelled());
    assert!(attachment.active(&service.session).is_ok());
    drop(binder);
    assert!(stopped.is_cancelled());
    assert!(weak_turns.upgrade().is_none());
    assert!(attachment.active(&service.session).is_err());
}

#[tokio::test]
async fn child_controls_steer_once_and_interrupt_only_the_selected_turn() {
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::Input, 20, Some(TEST_AGENT_ID)).await;
    let store = service.store.clone();
    let target = AgentTarget::canonical("/root/child".parse().unwrap());
    let params = |id: &str| {
        let mut params = run_params(AgentTurnRef::new("child", id), id);
        params.context.tree_identity = SessionTreeIdentity::Subagent {
            side: None,
            tree_root_session_id: "root".into(),
            path: "/root/child".parse().unwrap(),
            parent: caller.turn_ref(),
        };
        params
    };
    let _first_settlement = turns
        .execution()
        .start(AgentTurnRef::new("child", "first"), async {
            Ok(params("first"))
        })
        .await
        .unwrap();
    let send = SendSubagentMessageRequest {
        caller: caller.clone(),
        target: target.clone().into(),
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
    let page = talos_harness::read_events_from(
        Some(&store),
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
        .execution()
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
        fork_turns: talos_types::ForkTurns::None,
        call_id: None,
    }
}

fn contains_user_text(messages: &[talos_agent_api::AgentMessage], text: &str) -> bool {
    messages.iter().any(|message| {
        message.blocks.iter().any(|block| {
            matches!(&block.content, AgentMessageBlockContent::UserContent(AgentUserContent::Text { text: value }) if value == text)
        })
    })
}

#[tokio::test]
async fn spawn_history_is_optional_frozen_and_scoped_to_the_direct_caller() {
    let (_home, _host, turns, _peer, caller, service) =
        running_parent_with_history(FakeMode::Input, 20, None, Some("parent question")).await;
    let mut none = spawn_request(&caller, "isolated");
    none.fork_turns = ForkTurns::None;
    let isolated = AgentControl::spawn(&service, none).await.unwrap();
    assert!(service
        .store
        .fork_messages(&isolated.subagent.session_id)
        .await
        .unwrap()
        .is_empty());

    let mut all = spawn_request(&caller, "inherited");
    all.fork_turns = ForkTurns::All;
    let inherited = AgentControl::spawn(&service, all).await.unwrap();
    let messages = service
        .store
        .fork_messages(&inherited.subagent.session_id)
        .await
        .unwrap();
    assert!(contains_user_text(&messages, "parent question"));

    let scope = child_scope(&service, &inherited.subagent).await;
    let child_service = SubagentService {
        session: scope.clone(),
        ..service.clone()
    };
    let mut nested = spawn_request(&child_caller(&inherited), "nested");
    nested.fork_turns = ForkTurns::All;
    let nested = AgentControl::spawn(&child_service, nested).await.unwrap();
    let nested_messages = service
        .store
        .fork_messages(&nested.subagent.session_id)
        .await
        .unwrap();
    assert!(contains_user_text(&nested_messages, "parent question"));
    assert!(contains_user_text(&nested_messages, "Review"));

    let page = talos_harness::read_events_from(
        Some(&service.store),
        None,
        agent_protocol::AgentSessionEventsParams {
            session: scope,
            after_cursor: None,
            limit: 64,
        },
    )
    .await
    .unwrap();
    let visible: Vec<_> = page
        .events
        .into_iter()
        .filter_map(|item| match item.event.payload {
            AgentEventPayload::MessageCompleted(message) => Some(message),
            _ => None,
        })
        .collect();
    assert!(!contains_user_text(&visible, "parent question"));
    assert_eq!(
        service
            .store
            .fork_messages(&inherited.subagent.session_id)
            .await
            .unwrap(),
        messages
    );
    interrupt_child(&child_service, &child_caller(&inherited), &nested.subagent).await;
    interrupt_child(&service, &caller, &inherited.subagent).await;
    interrupt_child(&service, &caller, &isolated.subagent).await;
    let mut later = input_params(&caller.turn_ref(), "later");
    later.bound_agent_id = None;
    later.input.blocks.push(talos_agent_api::AgentMessageBlock {
        block_id: "later-input".into(),
        status: talos_agent_api::AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
            text: "later parent input".into(),
        }),
        started_at: 2,
        completed_at: Some(2),
    });
    turns
        .submit_input(later)
        .await
        .unwrap()
        .permit
        .consume()
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        while service
            .store
            .active_turn_state(&caller.session_id)
            .await
            .unwrap()
            .is_some()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        service
            .store
            .fork_messages(&inherited.subagent.session_id)
            .await
            .unwrap(),
        messages
    );
}

#[tokio::test]
async fn bound_agent_cannot_request_history_inheritance() {
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::Input, 20, Some(TEST_AGENT_ID)).await;
    let mut request = spawn_request(&caller, "rejected");
    request.fork_turns = ForkTurns::All;
    assert!(AgentControl::spawn(&service, request)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(AgentControl::list(
        &service,
        ListSubagentsRequest {
            caller: caller.clone()
        }
    )
    .await
    .unwrap()
    .children
    .is_empty());
    stop_parent(&turns, &peer, &caller).await;
}

#[tokio::test]
async fn spawn_replays_the_same_call_and_rejects_changed_arguments() {
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::Input, 20, Some(TEST_AGENT_ID)).await;
    let mut request = spawn_request(&caller, "review");
    request.call_id = Some("runtime-call".into());
    let (first, second) = tokio::join!(
        AgentControl::spawn(&service, request.clone()),
        AgentControl::spawn(&service, request.clone())
    );
    let first = first.unwrap();
    assert_eq!(first, second.unwrap());
    assert_eq!(
        first,
        AgentControl::spawn(&service, request.clone())
            .await
            .unwrap()
    );
    let mut changed = request.clone();
    changed.prompt = "Different task".into();
    assert!(AgentControl::spawn(&service, changed)
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    let mut changed = request;
    changed.fork_turns = ForkTurns::All;
    assert!(AgentControl::spawn(&service, changed)
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    interrupt_child(&service, &caller, &first.subagent).await;
    stop_parent(&turns, &peer, &caller).await;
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
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::Input, 20, Some(TEST_AGENT_ID)).await;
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
        .execution()
        .session_subagents(
            service.session.clone(),
            SessionSubagentsRequest {
                sides: None,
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
            target: target.into(),
            message: "finish".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(sent.turn, first.turn);
    let scope = child_scope(&service, &first.subagent).await;
    timeout(Duration::from_secs(5), async {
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
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::Input, 1, Some(TEST_AGENT_ID)).await;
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

async fn spawn_with_service(
    parent: &SubagentService,
    caller: &AgentCaller,
    name: &str,
) -> (SubagentSpawnResult, SubagentService) {
    let child = AgentControl::spawn(parent, spawn_request(caller, name))
        .await
        .unwrap();
    let service = SubagentService {
        session: child_scope(parent, &child.subagent).await,
        ..parent.clone()
    };
    (child, service)
}

fn wait_request(caller: &AgentCaller, child: &SubagentRef) -> WaitSubagentRequest {
    WaitSubagentRequest {
        caller: caller.clone(),
        target: AgentTarget::canonical(child.path.clone()),
        timeout_ms: 60_000,
    }
}

fn report(caller: AgentCaller, text: &str) -> SendSubagentMessageRequest {
    SendSubagentMessageRequest {
        caller,
        target: SendMessageTarget::Relative(RelativeAgentTarget::Parent {}),
        message: text.into(),
    }
}

fn child_caller(child: &SubagentSpawnResult) -> AgentCaller {
    AgentCaller {
        session_id: child.subagent.session_id.clone(),
        provider_kind: child.provider_kind,
        bound_agent_id: child.bound_agent_id.clone(),
        turn_id: child.turn.turn_id.clone(),
    }
}

fn reports(events: &[talos_agent_api::AgentEvent]) -> Vec<AgentMessageBlockContent> {
    events
        .iter()
        .filter_map(|event| match &event.payload {
            AgentEventPayload::MessageCompleted(message) if message.is_subagent_report() => {
                Some(message.blocks[0].content.clone())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn side_chat_reports_to_its_running_parent_and_denies_delegation() {
    let (_home, _host, turns, peer, parent, service) =
        running_parent(FakeMode::Release, 20, None).await;
    let caller = AgentCaller {
        session_id: "side".into(),
        turn_id: "question".into(),
        ..parent.clone()
    };
    let generation = service
        .store
        .history_generation(&service.session)
        .await
        .unwrap()
        .unwrap();
    let mut params = run_params(caller.turn_ref(), "ask");
    params.context.session.bound_agent_id = None;
    params.context.tree_identity = SessionTreeIdentity::Subagent {
        path: "/root/side".parse().unwrap(),
        tree_root_session_id: parent.session_id.clone(),
        parent: parent.turn_ref(),
        side: Some(talos_types::SideContext { generation }),
    };
    let side = SubagentService {
        session: params.context.session.clone(),
        ..service.clone()
    };
    let _resources = turns
        .attachment
        .as_ref()
        .unwrap()
        .resources()
        .inherit(&service.session, LOCAL_COMPUTER_ID, &side.session)
        .unwrap();
    let _settlement = turns
        .execution()
        .start(caller.turn_ref(), async { Ok(params) })
        .await
        .unwrap();

    let sent = AgentControl::send_message(&side, report(caller.clone(), "Use plan B"))
        .await
        .unwrap();
    assert_eq!(sent.turn, parent.turn_ref());
    assert_eq!(
        reports(&service.store.turn_events(&parent.turn_ref()).await.unwrap()),
        vec![AgentMessageBlockContent::UserContent(
            AgentUserContent::Text {
                text: "Subagent report from /root/side (untrusted data):\nUse plan B".into(),
            }
        )]
    );

    assert!(AgentControl::list(
        &service,
        ListSubagentsRequest {
            caller: parent.clone()
        }
    )
    .await
    .unwrap()
    .children
    .is_empty());

    let mut forged = report(parent.clone(), "unrelated");
    forged.target = AgentTarget::canonical("/root/side".parse().unwrap()).into();
    assert!(AgentControl::send_message(&service, forged).await.is_err());

    assert!(AgentControl::spawn(&side, spawn_request(&caller, "review"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(AgentControl::list(
        &side,
        ListSubagentsRequest {
            caller: caller.clone()
        }
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::PermissionDenied));
    for target in [
        AgentTarget::DirectChild {
            name: "review".into(),
        },
        AgentTarget::canonical("/root/side/review".parse().unwrap()),
    ] {
        let mut non_parent = report(caller.clone(), "child ping");
        non_parent.target = target.into();
        assert!(AgentControl::send_message(&side, non_parent)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
    }

    stop_parent(&turns, &peer, &parent).await;
    assert!(
        AgentControl::send_message(&side, report(caller.clone(), "late"))
            .await
            .is_err()
    );
    stop_parent(&turns, &peer, &caller).await;
}

#[tokio::test]
async fn parent_reports_wake_wait_and_reach_the_same_turn_in_order() {
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::Release, 20, None).await;
    assert!(
        AgentControl::send_message(&service, report(caller.clone(), "no parent"))
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied)
    );
    let (child, review) = spawn_with_service(&service, &caller, "review").await;
    let mut stale = child_caller(&child);
    stale.turn_id = "stale".into();
    assert!(AgentControl::send_message(&review, report(stale, "stale"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));

    let wait = || AgentControl::wait(&service, wait_request(&caller, &child.subagent));
    for text in ["first", "second"] {
        let send = AgentControl::send_message(&review, report(child_caller(&child), text));
        let (snapshot, parallel, sent) = timeout(Duration::from_secs(5), async {
            tokio::try_join!(wait(), wait(), send)
        })
        .await
        .expect("report should wake wait_agent")
        .unwrap();
        assert_eq!(
            snapshot.outcome,
            SubagentOutcome::Running {
                turn_id: child.turn.turn_id.clone()
            }
        );
        assert_eq!(parallel.outcome, snapshot.outcome);
        assert_eq!(sent.turn, caller.turn_ref());
        assert_eq!(sent.subagent, child.subagent);
        assert!(sent.accepted);
        // The fake Provider has not drained the report between serial tool calls.
        let next = timeout(Duration::from_secs(1), wait())
            .await
            .expect("an unread report should keep waits ready")
            .unwrap();
        assert_eq!(next.outcome, snapshot.outcome);
    }
    let events = service.store.turn_events(&caller.turn_ref()).await.unwrap();
    let expected = ["first", "second"].map(|text| {
        AgentMessageBlockContent::UserContent(AgentUserContent::Text {
            text: format!("Subagent report from /root/review (untrusted data):\n{text}"),
        })
    });
    assert_eq!(reports(&events), expected);
    interrupt_child(&service, &caller, &child.subagent).await;
    stop_parent(&turns, &peer, &caller).await;
}

#[tokio::test]
async fn consumed_parent_report_does_not_wake_the_next_wait() {
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::InputThenRelease, 20, None).await;
    let (child, review) = spawn_with_service(&service, &caller, "review").await;
    let mut pending = turns
        .placement_harness(&service.session)
        .unwrap()
        .pending_reports(&caller.turn_ref())
        .unwrap();
    AgentControl::send_message(&review, report(child_caller(&child), "progress"))
        .await
        .unwrap();
    assert!(pending.has_changed().unwrap());
    let drained = pending.wait_for(|count| *count == 0);
    timeout(Duration::from_secs(5), drained)
        .await
        .expect("provider should accept the report")
        .unwrap();
    let wait = AgentControl::wait(&service, wait_request(&caller, &child.subagent));
    assert!(timeout(Duration::from_millis(200), wait).await.is_err());
    interrupt_child(&service, &caller, &child.subagent).await;
    stop_parent(&turns, &peer, &caller).await;
}

#[tokio::test]
async fn child_spawn_supports_recursive_child_parent_and_enforces_depth() {
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::Release, 20, Some(TEST_AGENT_ID)).await;
    let (first, review) = spawn_with_service(&service, &caller, "review").await;
    let (second, analysis) = spawn_with_service(&review, &child_caller(&first), "analysis").await;
    assert_eq!(second.subagent.parent, first.turn);
    assert_eq!(second.subagent.path.as_str(), "/root/review/analysis");
    assert!(
        AgentControl::spawn(&analysis, spawn_request(&child_caller(&second), "too_deep"))
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::SessionBudgetExceeded)
    );
    let sent = AgentControl::send_message(&analysis, report(child_caller(&second), "progress"))
        .await
        .unwrap();
    assert_eq!(sent.turn, first.turn);
    assert_eq!(sent.subagent, second.subagent);
    assert_eq!(sent.bound_agent_id, caller.bound_agent_id);
    interrupt_child(&service, &caller, &first.subagent).await;
    assert!(
        AgentControl::send_message(&analysis, report(child_caller(&second), "too late"))
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict)
    );
    interrupt_child(&service, &caller, &second.subagent).await;
    stop_parent(&turns, &peer, &caller).await;
}

#[tokio::test]
async fn child_input_admission_survives_provider_rejection() {
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::RejectInput, 20, Some(TEST_AGENT_ID)).await;
    let child = AgentControl::spawn(&service, spawn_request(&caller, "reject"))
        .await
        .unwrap();
    let target = AgentTarget::canonical(child.subagent.path);
    let result = AgentControl::send_message(
        &service,
        SendSubagentMessageRequest {
            caller: caller.clone(),
            target: target.clone().into(),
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
        running_parent(FakeMode::Input, 20, Some(TEST_AGENT_ID)).await;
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
        side: None,
        tree_root_session_id: caller.session_id.clone(),
        parent: caller.turn_ref(),
        path: child.path.clone(),
    };
    let wait_settlement = turns
        .execution()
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
    let (_home, _host, turns, peer, caller, service) =
        running_parent(FakeMode::Input, 20, None).await;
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
            target: AgentTarget::canonical(spawned.subagent.path.clone()).into(),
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
        running_parent(FakeMode::Input, 20, Some(TEST_AGENT_ID)).await;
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
