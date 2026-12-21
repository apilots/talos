use super::super::tests::{config_with_model, create_session_params};
use crate::test_support::recording_provider::{
    RecordingAgentCoordinator, RecordingAgentExecution, RecordingProvider,
};
use std::sync::Arc;

use crate::session::{CreateSessionParams, SessionService};
use agent_protocol::AgentEventReducer;
use talos_agent_api::{AgentEvent, AgentEventPayload, AgentStopReason, AgentTurnCompleted};
use talos_coordinator::AgentCoordinator;
use talos_store::project::{ProjectStore, StorageProjectStore};
use talos_store::session::{DatabaseSessionStore, SessionRecord};
use talos_types::talos::SessionSource;
use talos_types::{
    AgentTurnRef, SessionConf, SessionTreeIdentity, SubagentRef, UserPermissionMode,
};
struct TestServices {
    sessions: Arc<SessionService>,
    store: Arc<DatabaseSessionStore>,
    journal: Arc<talos_agent_store::WorkerExecutionStore>,
    project_id: String,
    _workspace: tempfile::TempDir,
}

async fn test_services() -> TestServices {
    let config = config_with_model("anthropic", "test-model");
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
    let coordinator = crate::test_support::with_worker_environment(
        coordinator,
        Arc::new(
            talos_worker::manager::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                Some(workspace.path().to_path_buf()),
            )
            .with_execution_history(journal.clone())
            .with_worktrees(Arc::new(
                talos_worker::workspace::WorkerWorktreeService::new(
                    journal.clone(),
                    workspace.path().to_path_buf(),
                ),
            )),
        ),
    );
    let projects = Arc::new(StorageProjectStore::new(storage).await.unwrap());
    let project = projects
        .create_project_on_node("Project", workspace.path(), "user-1", "embedded")
        .await
        .unwrap();
    coordinator
        .worker_environment("embedded", "user-1")
        .await
        .unwrap()
        .import_project(
            SessionService::environment_context("user-1", None),
            agent_protocol::ProjectDetails {
                project_id: project.project_id.clone(),
                name: project.name,
                directory: workspace
                    .path()
                    .canonicalize()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .into(),
                created_at: project.created_at,
                updated_at: project.updated_at,
            },
        )
        .await
        .unwrap();
    let project_id = project.project_id;
    let sessions = Arc::new(SessionService::new(
        store.clone(),
        projects,
        coordinator.clone(),
    ));
    TestServices {
        sessions,
        store,
        journal,
        project_id,
        _workspace: workspace,
    }
}

impl TestServices {
    async fn record(&self, id: &str) -> SessionRecord {
        self.sessions.load_record(id).await.unwrap().unwrap()
    }
}

fn params(services: &TestServices, session_id: &str, agent_id: &str) -> CreateSessionParams {
    CreateSessionParams {
        session_id: Some(session_id.into()),
        project_id: Some(services.project_id.clone()),
        conf: Some(SessionConf {
            user_permission_mode: Some(UserPermissionMode::FullAccess),
            ..Default::default()
        }),
        ..create_session_params(SessionSource::system(), agent_id, None)
    }
}

async fn create_parent(services: &TestServices, id: &str, turn: &str) -> AgentTurnRef {
    let parent = services
        .sessions
        .create_session(params(services, id, "default"))
        .await
        .unwrap();
    let identity = AgentTurnRef::new(parent.id, turn);
    let message = crate::turn::completed_agent_user_input(
        turn,
        "message-parent",
        crate::test_support::test_user_input("running parent"),
        1,
    )
    .unwrap();
    crate::test_worker::seed_running_worker(
        &services.sessions,
        &services.store,
        &services.journal,
        identity.clone(),
        message,
    )
    .await;
    identity
}

async fn admit_child(
    services: &TestServices,
    parent: &AgentTurnRef,
    id: &str,
    finished: bool,
) -> SubagentRef {
    let root = services.record(&parent.session_id).await;
    let mut context = services
        .sessions
        .build_prepared_agent_context(&root, parent.clone(), None)
        .await
        .unwrap();
    let child = SubagentRef {
        session_id: id.into(),
        path: format!("/root/{id}").parse().unwrap(),
        parent: parent.clone(),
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
        parent: parent.clone(),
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
    let mut events =
        crate::test_support::canonical_user_admission(context.identity(), input, 1, true);
    if finished {
        events.push(AgentEvent {
            identity: context.identity(),
            sequence: events.last().unwrap().sequence + 1,
            occurred_at: 2,
            payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            }),
        });
    }
    crate::test_worker::seed_journal(&services.journal, async { context }, events, None, None)
        .await;
    child
}
#[tokio::test]
async fn session_page_lists_only_admitted_children_active_first_with_independent_history() {
    use talos_types::{SessionSubagentStatus as Status, SessionSubagentsRequest};
    let services = test_services().await;
    let parent = create_parent(&services, "parent-1", "turn-parent").await;
    let root = services.record(&parent.session_id).await;
    let other = create_parent(&services, "other-parent", "other-turn").await;
    admit_child(&services, &other, "foreign", false).await;
    let running = admit_child(&services, &parent, "running", false).await;
    let finished = admit_child(&services, &parent, "done", true).await;
    assert!(services
        .sessions
        .load_record(&running.session_id)
        .await
        .unwrap()
        .is_none());
    let page = |cursor| {
        services.sessions.session_subagents(
            &root,
            SessionSubagentsRequest {
                session_id: parent.session_id.clone(),
                cursor,
                limit: Some(1),
            },
        )
    };
    let first = page(None).await.unwrap();
    assert_eq!(first.data.len(), 1);
    assert_eq!(first.data[0].subagent, running);
    assert_eq!(first.data[0].status, Status::Running);
    assert_eq!(first.data[0].model_selection.model_ref.id, "test-model");
    assert_eq!(first.next_cursor, Some(running.session_id.clone()));
    let second = page(first.next_cursor).await.unwrap();
    assert_eq!(second.data.len(), 1);
    assert_eq!(second.data[0].subagent, finished);
    assert_eq!(second.data[0].status, Status::Completed);
    assert_eq!(second.data[0].status_at, 2);
    let done = services.record(&finished.session_id).await;
    assert_eq!(done.created_at, 1000);
    assert_eq!(done.last_activity, 2000);
    let row = services.record(&running.session_id).await;
    assert_eq!(row.project_id.as_ref(), Some(&services.project_id));
    assert_eq!(
        row.conf.user_permission_mode,
        Some(UserPermissionMode::FullAccess)
    );
    assert_eq!(
        row.conf.model_selection.as_ref(),
        Some(&first.data[0].model_selection)
    );
    assert_eq!(row.tree_root_session_id.as_ref(), Some(&root.id));
    assert_eq!(
        services.sessions.worker_tree_identity(&row).await.unwrap(),
        SessionTreeIdentity::Subagent {
            tree_root_session_id: root.id.clone(),
            parent: running.parent.clone(),
            path: running.path
        }
    );
    assert!(second.next_cursor.is_none());
    assert_eq!(page(None).await.unwrap().data, first.data);
    assert!(page(Some("foreign".into())).await.is_err());
}

#[tokio::test]
async fn worker_directory_preserves_children_without_a_turn() {
    let services = test_services().await;
    let root = services
        .sessions
        .create_session(params(&services, "legacy-root", "default"))
        .await
        .unwrap();
    let parent = AgentTurnRef::new(&root.id, "turn-parent");
    let scope = services
        .sessions
        .build_agent_session_context(&root)
        .await
        .unwrap();
    let child = SubagentRef {
        session_id: "pending-child".into(),
        path: "/root/pending_child".parse().unwrap(),
        parent: parent.clone(),
    };
    services
        .journal
        .import_subagents(
            &scope,
            None,
            vec![agent_protocol::ChildSession {
                subagent: child.clone(),
                agent_id: "reviewer".into(),
                model_selection: None,
                created_at: 1,
                last_activity: 1,
            }],
            true,
        )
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
    assert!(page.data.is_empty());
    let records = services
        .journal
        .child_sessions(&scope, &root.id, None, None)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0.subagent.session_id, child.session_id);
    assert_eq!(records[0].0.subagent.parent, parent);
}

#[tokio::test]
async fn replayed_spawn_projects_child_history_before_the_first_page_request() {
    use talos_agent_api::{
        AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
        AgentMessageRole, AgentMessageStatus, AgentToolResult,
    };
    use talos_types::{CollaborationToolResult, SubagentSpawnResult, TalosContentItem};
    let services = test_services().await;
    let parent = create_parent(&services, "parent-1", "turn-parent").await;
    let child = admit_child(&services, &parent, "review", true).await;
    let turn = AgentTurnRef::new(&child.session_id, "turn-review");

    let scope = services
        .journal
        .session_scope(&parent.session_id)
        .await
        .unwrap()
        .unwrap();
    let checkpoint = services.journal.checkpoint(&parent).await.unwrap().unwrap();
    let sequence = checkpoint.last_sequence + 1;
    let mut reducer = AgentEventReducer::from_checkpoint(parent.clone(), checkpoint).unwrap();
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
    let events = crate::test_support::canonical_completed_message_events(parent, message, sequence);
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
    let mut event_service = crate::TimelineEventService::new(services.store.clone());
    event_service.sessions = Some(services.sessions.clone());
    let event_service = Arc::new(event_service);
    let driver = crate::turn::AgentExecutionDriver::new(
        services.sessions.coordinator.clone(),
        event_service.clone(),
        services.sessions.clone(),
    );
    let turns = crate::turn::TurnService::new(driver.clone(), Default::default()).shared();
    driver.deliver_events(&scope).await.unwrap();
    let row = services.record(&child.session_id).await;
    assert_eq!(row.agent_id, scope.agent_id);
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        turns.drain_execution_delivery(),
    )
    .await
    .unwrap();
    assert!(event_service
        .pending_worker_settlements(&child.session_id)
        .await
        .unwrap()
        .is_empty());
    let history = services.journal.turn_events(&turn).await.unwrap();
    assert!(matches!(
        history.last().unwrap().payload,
        AgentEventPayload::TurnCompleted(_)
    ));
    let child_scope = services
        .journal
        .session_scope(&child.session_id)
        .await
        .unwrap()
        .unwrap();
    let page = services
        .journal
        .read_events(agent_protocol::AgentSessionEventsParams {
            session: child_scope,
            after_cursor: None,
            limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
        })
        .await
        .unwrap();
    assert_eq!(
        event_service
            .delivery_cursor(&child.session_id)
            .await
            .unwrap()
            .unwrap(),
        page.next_cursor,
    );
}
