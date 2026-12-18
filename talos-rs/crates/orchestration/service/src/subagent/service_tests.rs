use crate::test_support::recording_provider::{
    RecordingAgentCoordinator, RecordingAgentExecution, RecordingProvider,
};
use std::sync::Arc;

use crate::test_support::{canonical_completed_message_events, canonical_user_admission};

use agent_protocol::AgentRunParams;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEvent as CanonicalAgentEvent,
    AgentEventPayload as CanonicalAgentEventPayload, AgentMessage, AgentMessageBlock,
    AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics, AgentStopReason, AgentTurnCompleted,
};
use talos_coordinator::AgentCoordinator;
use talos_error::TalosError;
use talos_store::profile::{DatabaseProfileStore, ProfileStore};
use talos_store::project::StorageProjectStore;
use talos_store::session::{
    AgentExecutionStore, DatabaseSessionStore, SessionQuery, SessionRecord, SessionStore,
};
use talos_types::talos::{SessionSource, SessionSourceProvider, SessionSourceType};
use talos_types::{
    AgentCaller, AgentTarget, AgentTurnRef, FollowUpSubagentRequest, InterruptSubagentRequest,
    ListSubagentsRequest, ModelRef, ModelSelection, SendSubagentMessageRequest, SessionConf,
    SpawnSubagentRequest, SubagentOutcome, SubagentRef, TalosConfig, UserPermissionMode,
    WaitSubagentRequest,
};

use super::SubagentService;
use crate::session::{CreateSessionParams, SessionService};
use crate::turn::TurnService;
use crate::TimelineEventService;

#[path = "list_tests.rs"]
mod list_tests;

#[path = "authorization_tests.rs"]
mod authorization_tests;
#[path = "follow_up_tests.rs"]
mod follow_up_tests;
#[path = "interrupt_tests.rs"]
mod interrupt_tests;
#[path = "message_tests.rs"]
mod message_tests;
#[path = "wait_tests.rs"]
mod wait_tests;

struct TestServices {
    subagents: SubagentService,
    sessions: Arc<SessionService>,
    store: Arc<DatabaseSessionStore>,
    executor: Arc<RecordingAgentExecution>,
    timeline: Arc<TimelineEventService>,
    journal: Arc<talos_agent_store::WorkerExecutionStore>,
    _workspace: tempfile::TempDir,
}

fn message_text(message: &talos_agent_api::AgentMessage) -> Option<&str> {
    match message.blocks.first()?.content {
        talos_agent_api::AgentMessageBlockContent::UserContent(
            talos_agent_api::AgentUserContent::Text { ref text },
        ) => Some(text),
        _ => None,
    }
}

async fn test_services() -> TestServices {
    test_services_uninitialized().await
}

async fn test_services_uninitialized() -> TestServices {
    test_services_with_config(test_config()).await
}

async fn test_services_with_config(config: TalosConfig) -> TestServices {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let workspace = tempfile::tempdir().unwrap();
    let config = config.with_workspace_definition(talos_config::WorkspaceDefinition::new(
        talos_config::DEFAULT_WORKSPACE_ID,
        workspace.path().to_path_buf(),
    ));
    let executor = Arc::new(RecordingAgentExecution::default());
    let coordinator: Arc<dyn AgentCoordinator> = Arc::new(RecordingAgentCoordinator);
    let (coordinator, journal) = crate::test_worker::durable_with_provider_and_fault_and_queue(
        crate::test_support::with_environment(coordinator, config.clone()).await,
        RecordingProvider::subagent(executor.clone()),
        Arc::default(),
        talos_worker::agent::message_queue::SessionMessageQueueService::new(10).unwrap(),
        config.clone(),
    )
    .await;
    let sessions = Arc::new(SessionService::new(
        store.clone(),
        Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap()),
        config.clone(),
        coordinator.clone(),
    ));
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(&storage));
    let turns = Arc::new(TurnService::new(
        crate::turn::AgentExecutionDriver::new(
            coordinator,
            store.clone(),
            event_service.clone(),
            sessions.clone(),
        ),
        profile_store,
        config,
        Arc::new(agent_protocol::NodeAdmissionGates::default()),
    ));
    let subagents = SubagentService::new(sessions.clone(), turns, event_service.clone());
    TestServices {
        subagents,
        sessions,
        store,
        executor,
        timeline: event_service,
        journal,
        _workspace: workspace,
    }
}

fn test_config() -> TalosConfig {
    let mut config = TalosConfig::default();
    config.llm.model = "test-model".to_string();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Test model".to_string(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new("test-model".to_string())
    }];
    let mut alternate = config.llm.anthropic.models[0].clone();
    alternate.id = "alternate-model".into();
    alternate.reasoning = true;
    alternate.reasoning_effort = talos_types::ReasoningEffort::Medium;
    alternate.reasoning_efforts = Some(vec![
        talos_types::ReasoningEffort::Medium,
        talos_types::ReasoningEffort::High,
    ]);
    config.llm.anthropic.models.push(alternate);
    config
}

async fn create_parent(services: &TestServices) -> AgentCaller {
    create_parent_named(services, "parent-1", "turn-parent").await
}

async fn create_parent_named(
    services: &TestServices,
    session_id: &str,
    turn_id: &str,
) -> AgentCaller {
    create_parent_with_agent(services, session_id, turn_id, "default").await
}

async fn create_parent_with_agent(
    services: &TestServices,
    session_id: &str,
    turn_id: &str,
    agent_id: &str,
) -> AgentCaller {
    create_parent_with_conf(
        services,
        session_id,
        turn_id,
        agent_id,
        SessionConf::default(),
    )
    .await
}

async fn create_parent_with_conf(
    services: &TestServices,
    session_id: &str,
    turn_id: &str,
    agent_id: &str,
    conf: SessionConf,
) -> AgentCaller {
    let parent = services
        .sessions
        .create_session(CreateSessionParams {
            session_id: Some(session_id.to_string()),
            source: SessionSource {
                source_type: SessionSourceType::System,
                source_provider: SessionSourceProvider::System,
                channel_id: None,
                thread_id: None,
                environment: None,
            },
            user_id: "user-1".to_string(),
            target_agent: agent_id.to_string(),
            execution_node_id: "embedded".to_string(),
            model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                provider: "anthropic".to_string(),
                id: "test-model".to_string(),
            })),
            conf: Some(conf),
            workspace_id: "default".to_string(),
            project_id: None,
            current_directory: None,
        })
        .await
        .unwrap();
    let parent_ref = AgentCaller {
        session_id: parent.id,
        turn_id: turn_id.to_string(),
        agent_id: agent_id.to_string(),
    };
    let identity = talos_agent_api::AgentTurnRef::new(&parent_ref.session_id, &parent_ref.turn_id);
    let message = crate::turn::completed_agent_user_input(
        &parent_ref.turn_id,
        "message-parent",
        crate::test_support::test_user_input("running parent"),
        1,
    )
    .unwrap();
    crate::test_worker::seed_running_worker(
        services.sessions.as_ref(),
        services.store.as_ref(),
        services.journal.as_ref(),
        identity,
        message,
    )
    .await;
    parent_ref
}

fn spawn_request(
    caller: AgentCaller,
    task_name: &str,
    prompt: impl Into<String>,
) -> SpawnSubagentRequest {
    SpawnSubagentRequest {
        caller,
        task_name: task_name.to_owned(),
        prompt: prompt.into(),
        model_selection: None,
    }
}

async fn running_child_fixture() -> (TestServices, AgentCaller, SubagentRef, String) {
    let services = test_services().await;
    let parent = create_parent(&services).await;
    let (child, turn_id) = create_running_child(&services, parent.clone()).await;
    (services, parent, child, turn_id)
}

async fn create_running_child(
    services: &TestServices,
    parent: AgentCaller,
) -> (SubagentRef, String) {
    create_running_child_named(services, parent, "child-running").await
}

async fn create_running_child_named(
    services: &TestServices,
    parent: AgentCaller,
    session_id: &str,
) -> (SubagentRef, String) {
    let child = create_child_session(services, &parent, session_id).await;
    let turn_id = format!("turn-{session_id}");
    let identity = talos_agent_api::AgentTurnRef::new(&child.id, &turn_id);
    let message = crate::turn::completed_agent_user_input(
        &turn_id,
        "message-child",
        crate::test_support::test_user_input("running child"),
        1,
    )
    .unwrap();
    crate::test_worker::seed_running_worker(
        services.sessions.as_ref(),
        services.store.as_ref(),
        services.journal.as_ref(),
        identity,
        message,
    )
    .await;
    (
        SubagentRef {
            path: format!("/root/{}", session_id.replace('-', "_"))
                .parse()
                .unwrap(),
            session_id: child.id,
            parent: parent.turn_ref(),
        },
        turn_id,
    )
}

async fn create_live_running_child(
    services: &TestServices,
    parent: AgentCaller,
) -> (SubagentRef, String) {
    let session_id = "child-live";
    let child = create_child_session(services, &parent, session_id).await;
    *services.executor.hold_running_turn.lock().unwrap() = true;
    let started = services
        .subagents
        .turns
        .submit_subagent_turn_owned(
            child.clone(),
            talos_types::StartTurnRequest {
                agent_id: None,
                git_placement: None,
                node_id: None,
                session_id: child.id.clone(),
                input: crate::test_support::test_user_input("running child"),
                model_selection: None,
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
                client_request_id: None,
            },
            "reviewer".to_string(),
        )
        .await
        .unwrap();
    services.executor.recorded_turns(1).await;
    *services.executor.hold_running_turn.lock().unwrap() = false;
    (
        SubagentRef {
            path: "/root/child_live".parse().unwrap(),
            session_id: child.id,
            parent: parent.turn_ref(),
        },
        started.turn_id,
    )
}

async fn create_child_session(
    services: &TestServices,
    parent: &AgentCaller,
    session_id: &str,
) -> SessionRecord {
    services
        .sessions
        .create_subagent_session(
            CreateSessionParams {
                session_id: Some(session_id.to_string()),
                source: SessionSource {
                    source_type: SessionSourceType::System,
                    source_provider: SessionSourceProvider::System,
                    channel_id: None,
                    thread_id: None,
                    environment: None,
                },
                user_id: "user-1".to_string(),
                target_agent: "reviewer".to_string(),
                execution_node_id: "embedded".to_string(),
                model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                    provider: "anthropic".to_string(),
                    id: "test-model".to_string(),
                })),
                conf: None,
                workspace_id: "default".to_string(),
                project_id: None,
                current_directory: None,
            },
            parent.turn_ref(),
            parent.session_id.clone(),
            format!("/root/{}", session_id.replace('-', "_"))
                .parse()
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn settle_durable_turn(
    services: &TestServices,
    session_id: &str,
    turn_id: &str,
    payload: CanonicalAgentEventPayload,
) {
    let identity = talos_agent_api::AgentTurnRef::new(session_id, turn_id);
    let checkpoint = services
        .journal
        .checkpoint(&identity)
        .await
        .unwrap()
        .unwrap();
    crate::test_worker::seed_worker_events(
        services.sessions.as_ref(),
        services.store.as_ref(),
        services.journal.as_ref(),
        vec![CanonicalAgentEvent {
            identity,
            sequence: checkpoint.last_sequence + 1,
            occurred_at: 2,
            payload,
        }],
        None,
    )
    .await;
}

async fn settle_canonical_turn(
    sessions: &crate::session::SessionService,
    store: &DatabaseSessionStore,
    timeline: &TimelineEventService,
    journal: &talos_agent_store::WorkerExecutionStore,
    session_id: &str,
    turn_id: &str,
    payload: CanonicalAgentEventPayload,
) {
    let identity = talos_agent_api::AgentTurnRef::new(session_id, turn_id);
    let checkpoint = journal.checkpoint(&identity).await.unwrap().unwrap();
    let events = crate::test_worker::seed_worker_events(
        sessions,
        store,
        journal,
        vec![CanonicalAgentEvent {
            identity,
            sequence: checkpoint.last_sequence + 1,
            occurred_at: 2,
            payload,
        }],
        None,
    )
    .await;
    timeline.publish_committed(events);
}

async fn commit_agent_text(
    sessions: &crate::session::SessionService,
    store: &DatabaseSessionStore,
    timeline: &TimelineEventService,
    journal: &talos_agent_store::WorkerExecutionStore,
    identity: &talos_agent_api::AgentTurnRef,
    message_id: &str,
    content: AgentAssistantText,
) {
    let checkpoint = journal.checkpoint(identity).await.unwrap().unwrap();
    let message = AgentMessage {
        message_id: message_id.to_string(),
        turn_id: identity.turn_id.clone(),
        role: AgentMessageRole::Agent,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: format!("{message_id}-block"),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::AssistantText(content),
            started_at: 2,
            completed_at: Some(2),
        }],
        created_at: 2,
        completed_at: Some(2),
    };
    let message_events =
        canonical_completed_message_events(identity.clone(), message, checkpoint.last_sequence + 1);
    let events =
        crate::test_worker::seed_worker_events(sessions, store, journal, message_events, None)
            .await;
    timeline.publish_committed(events);
}

fn target(subagent: &SubagentRef) -> AgentTarget {
    AgentTarget::canonical(subagent.path.clone())
}

fn wait_request(
    caller: AgentCaller,
    subagent: &SubagentRef,
    timeout_ms: u64,
) -> WaitSubagentRequest {
    WaitSubagentRequest {
        caller,
        target: target(subagent),
        timeout_ms,
    }
}

#[tokio::test]
async fn spawn_creates_bound_child_and_initial_turn() {
    let services = test_services().await;
    let parent = create_parent(&services).await;

    let spawned = services
        .subagents
        .spawn(spawn_request(
            parent.clone(),
            "research",
            "Review the patch",
        ))
        .await
        .unwrap();
    let child = spawned.subagent.clone();

    let record = services
        .store
        .get_session_record(&child.session_id)
        .await
        .unwrap()
        .unwrap();
    let request = services.executor.recorded_turns(1).await[0].clone();
    assert_eq!(
        (
            child,
            record.agent_id,
            record.tree_identity,
            request.context.session.agent_id,
            message_text(&request.input),
            spawned.turn,
        ),
        (
            SubagentRef {
                path: "/root/research".parse().unwrap(),
                session_id: record.id.clone(),
                parent: parent.turn_ref(),
            },
            "default".to_string(),
            talos_store::session::SessionTreeIdentity::Subagent {
                parent: parent.turn_ref(),
                tree_root_session_id: "parent-1".to_string(),
                path: "/root/research".parse().unwrap(),
            },
            "default".to_string(),
            Some("Review the patch"),
            AgentTurnRef {
                session_id: record.id.clone(),
                turn_id: services.executor.stream_requests.lock().unwrap()[0]
                    .context
                    .turn_id
                    .clone(),
            },
        )
    );
    assert_eq!(
        services
            .store
            .list_session_records(&SessionQuery {
                tree_scope: talos_store::session::SessionTreeScope::Primary,
                ..SessionQuery::default()
            })
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn spawn_rejects_a_caller_agent_that_does_not_own_the_parent_session() {
    let services = test_services().await;
    let mut parent = create_parent(&services).await;
    parent.agent_id = "reviewer".to_string();

    let error = services
        .subagents
        .spawn(spawn_request(parent, "research", "Review the patch"))
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(services.executor.stream_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn spawn_rejects_inactive_or_child_parent() {
    let services = test_services().await;
    let parent = create_parent(&services).await;
    settle_canonical_turn(
        services.sessions.as_ref(),
        services.store.as_ref(),
        services.timeline.as_ref(),
        services.journal.as_ref(),
        &parent.session_id,
        &parent.turn_id,
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    )
    .await;
    let error = services
        .subagents
        .spawn(spawn_request(parent, "research", "Review the patch"))
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(services.executor.stream_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn spawn_rejects_an_initial_prompt_over_the_hard_byte_cap() {
    let services = test_services().await;
    let parent = create_parent(&services).await;

    let error = services
        .subagents
        .spawn(spawn_request(parent, "research", "x".repeat(32 * 1024 + 1)))
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn spawn_selects_a_child_model_without_changing_the_parent_or_falling_back() {
    let services = test_services().await;
    let parent = create_parent(&services).await;
    let selection = ModelSelection::new(
        ModelRef {
            provider: "anthropic".into(),
            id: "alternate-model".into(),
        },
        Some(talos_types::ReasoningEffort::High),
    );
    let mut request = SpawnSubagentRequest {
        model_selection: Some(selection.clone()),
        ..spawn_request(parent, "review", "Review")
    };
    let mut invalid = request.clone();
    invalid.model_selection.as_mut().unwrap().model_ref.id = "unconfigured".into();
    assert!(services.subagents.spawn(invalid).await.is_err());
    services.subagents.spawn(request.clone()).await.unwrap();
    let turns = services.executor.recorded_turns(1).await;
    assert_eq!(turns[0].context.model_selection, selection);
    request.task_name = "default_effort".into();
    request.model_selection.as_mut().unwrap().reasoning_effort = None;
    services.subagents.spawn(request.clone()).await.unwrap();
    let turns = services.executor.recorded_turns(2).await;
    let mut expected = selection;
    expected.reasoning_effort = Some(talos_types::ReasoningEffort::Medium);
    assert_eq!(turns[1].context.model_selection, expected);
    request.task_name = "sibling".into();
    request.model_selection = None;
    services.subagents.spawn(request).await.unwrap();
    let turns = services.executor.recorded_turns(3).await;
    assert_eq!(turns[2].context.model_selection.model_ref.id, "test-model");
}

#[tokio::test]
async fn spawn_supports_recursive_child_parent() {
    let services = test_services().await;
    *services.executor.hold_running_turn.lock().unwrap() = true;
    let permission_mode = UserPermissionMode::AskForApproval;
    let inherited_model = ModelSelection::new(
        ModelRef {
            provider: "anthropic".into(),
            id: "alternate-model".into(),
        },
        Some(talos_types::ReasoningEffort::High),
    );
    let parent = create_parent_with_conf(
        &services,
        "parent-1",
        "turn-parent",
        "default",
        SessionConf {
            model_selection: Some(inherited_model.clone()),
            user_permission_mode: Some(permission_mode),
        },
    )
    .await;
    let child_result = services
        .subagents
        .spawn(spawn_request(parent, "research", "Review the patch"))
        .await
        .unwrap();
    let child = child_result.subagent;

    let nested = services
        .subagents
        .spawn(spawn_request(
            AgentCaller {
                session_id: child.session_id.clone(),
                turn_id: child_result.turn.turn_id,
                agent_id: "default".to_string(),
            },
            "nested",
            "Review recursively",
        ))
        .await
        .unwrap()
        .subagent;

    assert_eq!(nested.path.as_str(), "/root/research/nested");
    assert_eq!(nested.parent.session_id, child.session_id);
    let requests = services.executor.recorded_turns(2).await;
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        assert_eq!(request.context.permission_mode, Some(permission_mode));
        assert_eq!(request.context.model_selection, inherited_model);
    }
}

#[tokio::test]
async fn child_admission_is_atomic_per_tree_and_releases_at_settlement() {
    let mut config = test_config();
    config.agent.subagent_admission.max_depth = std::num::NonZeroUsize::MIN;
    config.agent.subagent_admission.max_active_turns = std::num::NonZeroU32::MIN;
    let services = test_services_with_config(config).await;
    *services.executor.hold_running_turn.lock().unwrap() = true;
    let parent = create_parent(&services).await;
    let spawn = |caller: AgentCaller, name: &str| {
        services.subagents.spawn(spawn_request(
            caller,
            name,
            "Check one independent work item",
        ))
    };
    let (first, second) = tokio::join!(
        spawn(parent.clone(), "first"),
        spawn(parent.clone(), "second")
    );
    let (admitted, rejected) = match (first, second) {
        (Ok(admitted), Err(rejected)) | (Err(rejected), Ok(admitted)) => (admitted, rejected),
        _ => panic!("exactly one child must be admitted"),
    };
    assert!(
        rejected.is_code(talos_error::ErrorCode::SessionBudgetExceeded),
        "{rejected}"
    );
    let nested = spawn(
        AgentCaller {
            session_id: admitted.subagent.session_id.clone(),
            turn_id: admitted.turn.turn_id.clone(),
            agent_id: admitted.agent_id.clone(),
        },
        "nested",
    )
    .await
    .unwrap_err();
    assert!(nested.is_code(talos_error::ErrorCode::SessionBudgetExceeded));
    assert_eq!(
        services
            .sessions
            .list_subagent_tree_records(parent.session_id.clone(), None)
            .await
            .unwrap()
            .len(),
        1
    );

    let other_parent = create_parent_named(&services, "other-parent", "other-turn").await;
    spawn(other_parent, "independent").await.unwrap();
    let idle = create_child_session(&services, &parent, "idle-child").await;
    let idle = SubagentRef {
        path: "/root/idle_child".parse().unwrap(),
        session_id: idle.id,
        parent: parent.turn_ref(),
    };
    let error = services
        .subagents
        .follow_up(FollowUpSubagentRequest {
            caller: parent.clone(),
            target: target(&idle),
            prompt: "Continue independent work".to_string(),
        })
        .await
        .unwrap_err();
    assert!(
        error.is_code(talos_error::ErrorCode::SessionBudgetExceeded),
        "{error}"
    );
    settle_durable_turn(
        &services,
        &admitted.subagent.session_id,
        &admitted.turn.turn_id,
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    )
    .await;
    let (settled, previous_turn_id) =
        create_running_child_named(&services, parent.clone(), "child-settled").await;
    settle_durable_turn(
        &services,
        &settled.session_id,
        &previous_turn_id,
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    )
    .await;
    let next = spawn(parent.clone(), "next").await.unwrap();
    let resumed = services
        .subagents
        .follow_up(FollowUpSubagentRequest {
            caller: parent.clone(),
            target: target(&settled),
            prompt: "Continue the completed work".to_string(),
        })
        .await
        .unwrap();
    let SubagentOutcome::Running { turn_id } = resumed.outcome else {
        panic!("follow-up must be active at capacity");
    };
    assert_ne!(turn_id, previous_turn_id);

    settle_durable_turn(
        &services,
        &next.subagent.session_id,
        &next.turn.turn_id,
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    )
    .await;
    let blocked = spawn(parent, "blocked_by_follow_up").await.unwrap_err();
    assert!(blocked.is_code(talos_error::ErrorCode::SessionBudgetExceeded));
}
