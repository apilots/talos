use crate::test_support::recording_provider::{
    RecordingAgentCoordinator, RecordingAgentExecution, RecordingProvider,
};
use std::sync::Arc;

use crate::session::{CreateSessionParams, SessionService};
use agent_protocol::{
    AgentEventReducer, AgentExecutionCommand, AgentExecutionSettlement, AgentRunIntent,
    AgentRunParams,
};
use talos_agent_api::{AgentEvent, AgentEventPayload, AgentStopReason, AgentTurnCompleted};
use talos_coordinator::AgentCoordinator;
use talos_store::project::{ProjectStore, StorageProjectStore};
use talos_store::session::{DatabaseSessionStore, SessionRecord, SessionStore};
use talos_types::talos::SessionSource;
use talos_types::{
    AgentCaller, ModelRef, ModelSelection, SessionConf, SessionTreeIdentity, SubagentRef,
    TalosConfig, UserPermissionMode,
};
struct TestServices {
    profile: Arc<talos_store::profile::DatabaseProfileStore>,
    sessions: Arc<SessionService>,
    store: Arc<DatabaseSessionStore>,
    journal: Arc<talos_agent_store::WorkerExecutionStore>,
    project_id: String,
    _workspace: tempfile::TempDir,
}

async fn test_services() -> TestServices {
    let config = test_config();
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
        RecordingProvider::new(executor),
        Arc::default(),
        talos_worker::agent::message_queue::SessionMessageQueueService::new(10).unwrap(),
        config.clone(),
        Default::default(),
    )
    .await;
    let profile = Arc::new(talos_store::profile::DatabaseProfileStore::new(&storage));
    let projects = Arc::new(StorageProjectStore::new(storage).await.unwrap());
    let project_id = projects
        .create_project_on_node("Project", workspace.path(), "user-1", "embedded")
        .await
        .unwrap()
        .project_id;
    let sessions = Arc::new(SessionService::new(
        store.clone(),
        projects,
        config.clone(),
        coordinator.clone(),
    ));
    TestServices {
        profile,
        sessions,
        store,
        journal,
        project_id,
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
    config
}

async fn create_parent(services: &TestServices) -> AgentCaller {
    create_parent_named(services, "parent-1", "turn-parent").await
}

fn params(services: &TestServices, session_id: &str, agent_id: &str) -> CreateSessionParams {
    let conf = SessionConf {
        user_permission_mode: Some(UserPermissionMode::FullAccess),
        ..Default::default()
    };
    CreateSessionParams {
        session_id: Some(session_id.to_string()),
        source: SessionSource::system(),
        user_id: "user-1".to_string(),
        target_agent: agent_id.to_string(),
        execution_node_id: "embedded".to_string(),
        model_selection: Some(ModelSelection::without_reasoning(ModelRef {
            provider: "anthropic".to_string(),
            id: "test-model".to_string(),
        })),
        conf: Some(conf),
        workspace_id: "default".to_string(),
        project_id: Some(services.project_id.clone()),
        current_directory: None,
    }
}

async fn create_parent_named(
    services: &TestServices,
    session_id: &str,
    turn_id: &str,
) -> AgentCaller {
    let agent_id = "default";
    let parent = services
        .sessions
        .create_session(params(services, session_id, agent_id))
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

async fn create_child_session(
    services: &TestServices,
    parent: &AgentCaller,
    session_id: &str,
) -> SessionRecord {
    services
        .sessions
        .create_subagent_session(
            params(services, session_id, "reviewer"),
            parent.turn_ref(),
            parent.session_id.clone(),
            format!("/root/{}", session_id.replace('-', "_"))
                .parse()
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn admit_child(
    services: &TestServices,
    parent: &AgentCaller,
    id: &str,
    finished: bool,
) -> SubagentRef {
    let root = services
        .sessions
        .load_record(&parent.session_id)
        .await
        .unwrap()
        .unwrap();
    let mut context = services
        .sessions
        .build_prepared_agent_context(&root, parent.turn_ref(), None)
        .await
        .unwrap();
    let child = SubagentRef {
        session_id: id.into(),
        path: format!("/root/{id}").parse().unwrap(),
        parent: parent.turn_ref(),
    };
    services
        .journal
        .import_subagents(
            &context.session,
            None,
            vec![agent_protocol::ChildSession {
                subagent: child.clone(),
                agent_id: context.session.agent_id.clone(),
                model_selection: Some(context.model_selection.clone()),
                created_at: 1000,
                last_activity: 1000,
            }],
            true,
        )
        .await
        .unwrap();
    context.tree_identity = SessionTreeIdentity::Subagent {
        parent: parent.turn_ref(),
        path: child.path.clone(),
        tree_root_session_id: root.id,
    };
    context.session.session_id = id.into();
    context.turn_id = format!("turn-{id}");
    context.history_cursor = None;
    let input = crate::turn::completed_agent_user_input(
        &context.turn_id,
        "message-child",
        crate::test_support::test_user_input("running child"),
        1,
    )
    .unwrap();
    let events =
        crate::test_support::canonical_user_admission(context.identity(), input.clone(), 1, true);
    let mut reducer = AgentEventReducer::new(context.identity());
    for event in &events {
        reducer.apply(event.clone()).unwrap();
    }
    services
        .journal
        .admit(
            &context.session,
            &AgentExecutionCommand::Run {
                params: Box::new(AgentRunParams {
                    context: context.clone(),
                    input,
                    intent: AgentRunIntent::Start,
                    automation_origin: None,
                    command: None,
                    subagent_limit: None,
                }),
            },
            events,
            &reducer.checkpoint(),
        )
        .await
        .unwrap();
    if finished {
        let event = AgentEvent {
            identity: context.identity(),
            sequence: reducer.checkpoint().last_sequence + 1,
            occurred_at: 2,
            payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            }),
        };
        reducer.apply(event.clone()).unwrap();
        services
            .journal
            .append(
                &context.session,
                vec![event],
                &reducer.checkpoint(),
                Some(AgentExecutionSettlement::Finished {
                    metrics: Default::default(),
                    memory_usage: vec![],
                }),
            )
            .await
            .unwrap();
    }
    child
}
#[tokio::test]
async fn session_page_lists_only_admitted_children_active_first_with_independent_history() {
    use talos_types::{SessionSubagentStatus as Status, SessionSubagentsRequest};
    let services = test_services().await;
    let parent = create_parent(&services).await;
    let root = services
        .sessions
        .load_record(&parent.session_id)
        .await
        .unwrap()
        .unwrap();
    let other = create_parent_named(&services, "other-parent", "other-turn").await;
    admit_child(&services, &other, "foreign", false).await;
    let running = admit_child(&services, &parent, "running", false).await;
    let finished = admit_child(&services, &parent, "done", true).await;
    assert!(services
        .sessions
        .load_record(&running.session_id)
        .await
        .unwrap()
        .is_none());
    assert_eq!(root.project_id.as_ref(), Some(&services.project_id));
    assert_eq!(
        root.conf.user_permission_mode,
        Some(UserPermissionMode::FullAccess)
    );
    let request = |cursor| SessionSubagentsRequest {
        session_id: parent.session_id.clone(),
        cursor,
        limit: Some(1),
    };
    let first = services
        .sessions
        .session_subagents(&root, request(None))
        .await
        .unwrap();
    assert_eq!(first.data.len(), 1);
    assert_eq!(first.data[0].subagent, running);
    assert_eq!(first.data[0].status, Status::Running);
    assert_eq!(first.data[0].model_selection.model_ref.id, "test-model");
    assert_eq!(first.next_cursor, Some(running.session_id.clone()));
    let second = services
        .sessions
        .session_subagents(&root, request(first.next_cursor))
        .await
        .unwrap();
    assert_eq!(second.data.len(), 1);
    assert_eq!(second.data[0].subagent, finished);
    assert_eq!(second.data[0].status, Status::Completed);
    assert_eq!(second.data[0].status_at, 2);
    let done = services
        .sessions
        .load_record(&finished.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.created_at, 1000);
    assert_eq!(done.last_activity, 2000);
    let row = services
        .sessions
        .load_record(&running.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.project_id, root.project_id);
    assert_eq!(
        row.conf.user_permission_mode,
        root.conf.user_permission_mode
    );
    assert_eq!(
        row.conf.model_selection.as_ref(),
        Some(&first.data[0].model_selection)
    );
    assert_eq!(
        row.tree_identity,
        SessionTreeIdentity::Subagent {
            tree_root_session_id: root.id.clone(),
            parent: parent.turn_ref(),
            path: running.path
        }
    );
    assert!(second.next_cursor.is_none());
    let repeated = services
        .sessions
        .session_subagents(&root, request(None))
        .await
        .unwrap();
    assert_eq!(repeated.data, first.data);
    assert!(services
        .sessions
        .session_subagents(&root, request(Some("foreign".into())))
        .await
        .is_err());
}

#[tokio::test]
async fn legacy_directory_import_preserves_children_without_a_turn() {
    let services = test_services().await;
    let mut parent = create_parent(&services).await;
    let mut root = services
        .sessions
        .load_record(&parent.session_id)
        .await
        .unwrap()
        .unwrap();
    root.id = "legacy-root".into();
    parent.session_id = root.id.clone();
    services.store.insert_session_record(&root).await.unwrap();
    let child = create_child_session(&services, &parent, "pending-child").await;
    let scope = services
        .sessions
        .build_agent_session_context(&root)
        .await
        .unwrap();
    let page = services
        .sessions
        .session_subagents(
            &root,
            talos_types::SessionSubagentsRequest {
                session_id: root.id.clone(),
                cursor: None,
                limit: None,
            },
        )
        .await
        .unwrap();
    assert!(services.store.child_tree_imported(&root).await.unwrap());
    assert!(page.data.is_empty());
    let records = services
        .journal
        .child_sessions(&scope, &root.id, None, None)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0.subagent.session_id, child.id);
    assert_eq!(records[0].0.subagent.parent, parent.turn_ref());
}

#[tokio::test]
async fn replayed_spawn_projects_child_history_before_the_first_page_request() {
    use talos_agent_api::{
        AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
        AgentMessageRole, AgentMessageStatus, AgentToolResult,
    };
    use talos_store::session::AgentExecutionStore;
    use talos_types::{
        AgentTurnRef, CollaborationToolResult, SubagentSpawnResult, TalosContentItem,
    };
    let services = test_services().await;
    let parent = create_parent(&services).await;
    let child = admit_child(&services, &parent, "review", true).await;
    let turn = AgentTurnRef::new(&child.session_id, "turn-review");
    let identity = parent.turn_ref();
    let scope = services
        .journal
        .session_scope(&parent.session_id)
        .await
        .unwrap()
        .unwrap();
    let checkpoint = services
        .journal
        .checkpoint(&identity)
        .await
        .unwrap()
        .unwrap();
    let sequence = checkpoint.last_sequence + 1;
    let mut reducer = AgentEventReducer::from_checkpoint(identity.clone(), checkpoint).unwrap();
    let message = AgentMessage {
        message_id: "spawn-result".into(),
        turn_id: parent.turn_id.clone(),
        role: AgentMessageRole::Tool,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: "spawn-block".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::ToolResult(AgentToolResult {
                metrics: None,
                call_id: "spawn-call".into(),
                tool_name: "spawn_agent".into(),
                is_error: false,
                content: vec![TalosContentItem::SubagentResult {
                    result: CollaborationToolResult::SpawnAgent(SubagentSpawnResult {
                        subagent: child.clone(),
                        agent_id: "untrusted".into(),
                        turn: turn.clone(),
                    }),
                }],
            }),
            started_at: 3,
            completed_at: Some(3),
        }],
        created_at: 3,
        completed_at: Some(3),
    };
    let events =
        crate::test_support::canonical_completed_message_events(identity, message, sequence);
    for event in &events {
        reducer.apply(event.clone()).unwrap();
    }
    services
        .journal
        .append(&scope, events, &reducer.checkpoint(), None)
        .await
        .unwrap();
    assert!(services
        .sessions
        .load_record(&child.session_id)
        .await
        .unwrap()
        .is_none());
    let driver = crate::turn::AgentExecutionDriver::new(
        services.sessions.coordinator.clone(),
        services.store.clone(),
        Arc::new(crate::TimelineEventService::new(services.store.clone())),
        services.sessions.clone(),
    );
    let turns = crate::turn::TurnService::new(
        driver.clone(),
        services.profile.clone(),
        test_config(),
        Default::default(),
    )
    .shared();
    driver.project_worker(&scope).await.unwrap();
    let row = services
        .sessions
        .load_record(&child.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.agent_id, parent.agent_id);
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        turns.drain_execution_delivery(),
    )
    .await
    .unwrap();
    assert!(services
        .store
        .pending_worker_settlements(&child.session_id)
        .await
        .unwrap()
        .is_empty());
    let history = services
        .store
        .list_agent_turn_events(&turn, 64)
        .await
        .unwrap();
    assert!(matches!(
        history.last().unwrap().event.payload,
        AgentEventPayload::TurnCompleted(_)
    ));
}
