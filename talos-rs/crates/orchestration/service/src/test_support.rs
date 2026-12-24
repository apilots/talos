pub(crate) mod counting_storage;
pub(crate) mod recording_provider;

use std::path::Path;
pub(crate) use talos_store::test_support::{
    last_projected_event, test_session_record, DeliveryCommit, ProjectTestEvents,
    TestExecutionEvents,
};

use crate::coordinator::{AgentCoordinator, AgentSelectionParams};
use agent_protocol::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentRunExecution,
    AgentRunParams, AgentSessionContext,
};
use async_trait::async_trait;
use sqlx::SqlitePool;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentInterruptOutcome, AgentMessage, AgentMessageBlockCompleted,
    AgentMessageBlockStarted, AgentMessageBlockStatus, AgentMessageStarted, AgentMessageStatus,
    AgentUserContent, AgentUserInput,
};
use talos_error::TalosResult;
use talos_store::session::SessionStore;

pub(crate) async fn run_test_migrations(pool: &SqlitePool) {
    let migration_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    talos_store::migration::run_migrations(pool, &migration_dir)
        .await
        .expect("test migrations should run");
}

pub(crate) fn start_turn_request(session_id: &str, text: &str) -> talos_types::StartTurnRequest {
    talos_types::StartTurnRequest {
        agent_id: None,
        git_placement: None,
        node_id: None,
        session_id: session_id.to_string(),
        input: test_user_input(text),
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory: None,
        client_request_id: None,
    }
}

pub(crate) fn test_user_input(text: impl Into<String>) -> AgentUserInput {
    AgentUserInput {
        content: vec![AgentUserContent::Text { text: text.into() }],
    }
}

pub(crate) async fn timeline_fixture() -> (
    std::sync::Arc<talos_store::session::SqliteSessionStore>,
    crate::TimelineEventService,
) {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let store = std::sync::Arc::new(
        talos_store::session::SqliteSessionStore::new(storage)
            .await
            .expect("Session Store should initialize"),
    );
    let service = crate::TimelineEventService::new(store.clone());
    (store, service)
}

pub(crate) async fn admit_empty_user_turn(
    store: &talos_store::session::SqliteSessionStore,
    identity: &talos_agent_api::AgentTurnRef,
    message_id: &str,
) -> DeliveryCommit {
    let message = AgentMessage {
        message_id: message_id.to_string(),
        turn_id: identity.turn_id.clone(),
        role: talos_agent_api::AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: Vec::new(),
        created_at: 10,
        completed_at: Some(10),
    };
    commit_test_running_turn(store, identity.clone(), message).await
}

pub(crate) async fn complete_test_turn(
    store: &talos_store::session::SqliteSessionStore,
    identity: &talos_agent_api::AgentTurnRef,
    sequence: u64,
    occurred_at: i64,
) -> DeliveryCommit {
    let event = canonical_event(
        identity.clone(),
        sequence,
        occurred_at,
        AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    store
        .project_test_events(TestExecutionEvents::new(vec![event]))
        .await
        .expect("terminal event should commit")
}

pub(crate) fn canonical_event(
    identity: talos_agent_api::AgentTurnRef,
    sequence: u64,
    occurred_at: i64,
    payload: AgentEventPayload,
) -> AgentEvent {
    AgentEvent {
        identity,
        sequence,
        occurred_at,
        payload,
    }
}

pub(crate) fn canonical_user_admission(
    identity: talos_agent_api::AgentTurnRef,
    message: AgentMessage,
    sequence: u64,
    include_turn_started: bool,
) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    let message_sequence = if include_turn_started {
        sequence.saturating_add(1)
    } else {
        sequence
    };
    if include_turn_started {
        events.push(AgentEvent {
            identity: identity.clone(),
            sequence,
            occurred_at: message.created_at,
            payload: AgentEventPayload::TurnStarted(talos_agent_api::AgentTurnStarted {}),
        });
    }
    events.extend(canonical_completed_message_events(
        identity,
        message,
        message_sequence,
    ));
    events
}

pub(crate) fn canonical_completed_message_events(
    identity: talos_agent_api::AgentTurnRef,
    message: AgentMessage,
    mut sequence: u64,
) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    let mut started_message = message.clone();
    started_message.status = AgentMessageStatus::InProgress;
    started_message.blocks.clear();
    started_message.completed_at = None;
    events.push(AgentEvent {
        identity: identity.clone(),
        sequence,
        occurred_at: message.created_at,
        payload: AgentEventPayload::MessageStarted(AgentMessageStarted {
            message: started_message,
        }),
    });
    sequence = sequence.saturating_add(1);
    for block in &message.blocks {
        let mut started_block = block.clone();
        started_block.status = AgentMessageBlockStatus::Running;
        started_block.completed_at = None;
        events.push(AgentEvent {
            identity: identity.clone(),
            sequence,
            occurred_at: block.started_at,
            payload: AgentEventPayload::MessageBlockStarted(AgentMessageBlockStarted {
                message_id: message.message_id.clone(),
                block: started_block,
            }),
        });
        sequence = sequence.saturating_add(1);
        events.push(AgentEvent {
            identity: identity.clone(),
            sequence,
            occurred_at: block.completed_at.unwrap_or(block.started_at),
            payload: AgentEventPayload::MessageBlockCompleted(AgentMessageBlockCompleted {
                message_id: message.message_id.clone(),
                block: block.clone(),
            }),
        });
        sequence = sequence.saturating_add(1);
    }
    events.push(AgentEvent {
        identity,
        sequence,
        occurred_at: message.completed_at.unwrap_or(message.created_at),
        payload: AgentEventPayload::MessageCompleted(message),
    });
    events
}

pub(crate) async fn commit_test_running_turn(
    store: &talos_store::session::SqliteSessionStore,
    identity: talos_agent_api::AgentTurnRef,
    message: AgentMessage,
) -> DeliveryCommit {
    if store
        .get_session_record(&identity.session_id)
        .await
        .unwrap()
        .is_none()
    {
        store
            .insert_session_record(&test_session_record(&identity.session_id))
            .await
            .unwrap();
    }
    store
        .project_test_events(TestExecutionEvents::new(canonical_user_admission(
            identity, message, 1, true,
        )))
        .await
        .expect("canonical test Turn admission should commit")
}

macro_rules! impl_delegate_agent_coordinator {
    ($ty:ty { $($custom:tt)* }) => {
        #[async_trait]
        impl AgentCoordinator for $ty {
            fn session_gate(&self) -> Option<crate::turn::session_gate::SessionGate> {
                self.delegate.session_gate()
            }
            async fn resolve_agent(&self, params: AgentSelectionParams) -> TalosResult<String> {
                self.delegate.resolve_agent(params).await
            }
            async fn ensure_new_session_eligible(
                &self,
                agent_id: &str,
                user_id: &str,
                target_node_id: Option<&str>,
            ) -> TalosResult<()> {
                self.delegate
                    .ensure_new_session_eligible(agent_id, user_id, target_node_id)
                    .await
            }
            async fn interrupt(
                &self,
                params: AgentInterruptParams,
            ) -> TalosResult<AgentInterruptOutcome> {
                self.delegate.interrupt(params).await
            }
            async fn compact_session(&self, params: AgentContext) -> TalosResult<AgentRunExecution> {
                self.delegate.compact_session(params).await
            }
            async fn clear_session(
                &self,
                params: AgentSessionContext,
                expected_history_cursor: talos_types::SessionHistoryCursor,
            ) -> TalosResult<()> {
                self.delegate.clear_session(params, expected_history_cursor).await
            }
            async fn close_session(
                &self,
                params: AgentSessionContext,
                expected_history_cursor: talos_types::SessionHistoryCursor,
            ) -> TalosResult<()> {
                self.delegate
                    .close_session(params, expected_history_cursor)
                    .await
            }
            async fn start(&self, params: AgentRunParams) -> TalosResult<AgentRunExecution> {
                self.delegate.start(params).await
            }
            async fn submit_input(&self, params: AgentInputParams) -> TalosResult<AgentAdmission> {
                self.delegate.submit_input(params).await
            }
            async fn fork_session_history(
                &self,
                params: agent_protocol::AgentSessionForkParams,
            ) -> TalosResult<i64> {
                self.delegate.fork_session_history(params).await
            }
            async fn session_subagents(
                &self,
                root: AgentSessionContext,
                page: talos_types::SessionSubagentsRequest,
            ) -> TalosResult<agent_protocol::ChildPage> {
                self.delegate.session_subagents(root, page).await
            }
            async fn automation(
                &self,
                context: AgentContext,
                command: agent_protocol::AutomationCommand,
            ) -> TalosResult<agent_protocol::AutomationReply> {
                self.delegate.automation(context, command).await
            }
            async fn session_send(
                &self,
                context: AgentContext,
                owner: String,
                request: talos_types::SessionSendRequest,
            ) -> TalosResult<talos_types::SessionSendResponse> {
                self.delegate.session_send(context, owner, request).await
            }
            async fn message_queue(
                &self,
                context: AgentContext,
                command: agent_protocol::QueueCommand,
            ) -> TalosResult<agent_protocol::QueueReply> {
                self.delegate.message_queue(context, command).await
            }
            async fn generate_session_title(
                &self,
                params: agent_protocol::AgentSessionTitleParams,
            ) -> TalosResult<Option<agent_protocol::AgentSessionTitleResult>> {
                self.delegate.generate_session_title(params).await
            }
            async fn form_dream_memory(
                &self,
                params: agent_protocol::DreamMemoryParams,
            ) -> TalosResult<agent_protocol::DreamMemoryResult> {
                self.delegate.form_dream_memory(params).await
            }
            $($custom)*
        }
    };
}
pub(crate) use impl_delegate_agent_coordinator;

macro_rules! impl_noop_agent_coordinator {
    ($ty:ty { $($custom:tt)* }) => {
        #[async_trait]
        impl AgentCoordinator for $ty {
            async fn ensure_new_session_eligible(
                &self,
                _agent_id: &str,
                _user_id: &str,
                target_node_id: Option<&str>,
            ) -> TalosResult<()> {
                if let Some(node_id) = target_node_id {
                    if node_id.trim().is_empty() {
                        return Err(talos_error::TalosError::new(
                            talos_error::ErrorCode::InvalidRequest,
                            "Node ID cannot be empty",
                        ));
                    }
                    if node_id != talos_types::LOCAL_COMPUTER_ID {
                        return Err(talos_error::TalosError::new(
                            talos_error::ErrorCode::ResourceNotFound,
                            "Computer node was not found",
                        ));
                    }
                }
                Ok(())
            }
            async fn start(&self, _params: AgentRunParams) -> TalosResult<AgentRunExecution> {
                unreachable!("execution is delegated by the scenario Coordinator")
            }
            async fn submit_input(&self, _params: AgentInputParams) -> TalosResult<AgentAdmission> {
                unreachable!("input is delegated by the scenario Coordinator")
            }
            async fn clear_session(
                &self,
                _params: AgentSessionContext,
                _expected_history_cursor: talos_types::SessionHistoryCursor,
            ) -> TalosResult<()> {
                Ok(())
            }
            async fn close_session(
                &self,
                _params: AgentSessionContext,
                _expected_history_cursor: talos_types::SessionHistoryCursor,
            ) -> TalosResult<()> {
                Ok(())
            }
            $($custom)*
        }
    };
}
pub(crate) use impl_noop_agent_coordinator;

/// Minimal shared Coordinator fixture for Service tests that do not exercise
/// Agent execution. Scenario-specific tests should implement the port locally.
pub(crate) struct NoopAgentCoordinator;

impl_noop_agent_coordinator!(NoopAgentCoordinator {
    async fn resolve_agent(&self, _params: AgentSelectionParams) -> TalosResult<String> {
        Ok("default".to_string())
    }


    async fn interrupt(&self, _params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        Ok(AgentInterruptOutcome::Cancelled)
    }

    async fn compact_session(&self, _params: AgentContext) -> TalosResult<AgentRunExecution> {
        unreachable!("Agent compaction is outside this test scenario")
    }
});

/// Reuse the actual environment owner with deterministic fixture config and host paths.
pub(crate) async fn with_environment(
    delegate: std::sync::Arc<dyn AgentCoordinator>,
    config: talos_types::TalosConfig,
) -> std::sync::Arc<dyn AgentCoordinator> {
    let directory = tempfile::tempdir().unwrap();
    let store = std::sync::Arc::new(
        talos_store::SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    std::sync::Arc::new(EnvironmentCoordinator {
        delegate,
        environment: std::sync::Arc::new(
            crate::manager::Manager::new(
                std::sync::Arc::new(std::sync::RwLock::new(config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_execution_history(store.clone())
            .with_worktrees(std::sync::Arc::new(
                crate::workspace::WorktreeService::new(
                    store,
                    config.talos_paths().talos_home.clone(),
                ),
            )),
        ),
        _worktree_directory: Some(directory),
        embedded_owner: None,
    })
}

pub(crate) async fn session_service(
    store: std::sync::Arc<dyn talos_store::session::SessionStore>,
    projects: std::sync::Arc<dyn talos_store::project::ProjectStore>,
    config: talos_types::TalosConfig,
) -> crate::session::SessionService {
    let coordinator =
        with_environment(std::sync::Arc::new(NoopAgentCoordinator), config.clone()).await;
    crate::session::SessionService::new(store, projects, coordinator)
}

struct EnvironmentCoordinator {
    delegate: std::sync::Arc<dyn AgentCoordinator>,
    environment: std::sync::Arc<dyn agent_protocol::NodeEnvironment>,
    _worktree_directory: Option<tempfile::TempDir>,
    embedded_owner: Option<std::sync::Arc<dyn AgentCoordinator>>,
}
impl_delegate_agent_coordinator!(EnvironmentCoordinator {
    async fn read_session_execution_state(
        &self,
        context: AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        self.delegate.read_session_execution_state(context).await
    }

    async fn local_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<std::sync::Arc<dyn agent_protocol::NodeEnvironment>> {
        if self.embedded_owner.is_some() && node_id != talos_types::LOCAL_COMPUTER_ID {
            return self.delegate.local_environment(node_id, user_id).await;
        }
        Ok(self.environment.clone())
    }
    async fn session_harness(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<std::sync::Arc<dyn agent_protocol::AgentHarness>> {
        self.delegate.session_harness(context).await
    }
    async fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        self.delegate.read_session_events(params).await
    }
    async fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        self.delegate.read_execution_payload(params).await
    }
    async fn retire_session(
        &self,
        context: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.delegate.retire_session(context, expected).await
    }
});

pub(crate) fn with_local_environment(
    delegate: std::sync::Arc<dyn AgentCoordinator>,
    environment: std::sync::Arc<dyn agent_protocol::NodeEnvironment>,
) -> std::sync::Arc<dyn AgentCoordinator> {
    std::sync::Arc::new(EnvironmentCoordinator {
        delegate,
        environment,
        _worktree_directory: None,
        embedded_owner: None,
    })
}

pub(crate) fn with_retained_local_environment(
    delegate: std::sync::Arc<dyn AgentCoordinator>,
    environment: std::sync::Arc<dyn agent_protocol::NodeEnvironment>,
    owner: std::sync::Arc<dyn AgentCoordinator>,
) -> std::sync::Arc<dyn AgentCoordinator> {
    std::sync::Arc::new(EnvironmentCoordinator {
        delegate,
        environment,
        _worktree_directory: None,
        embedded_owner: Some(owner),
    })
}

pub(crate) struct JournalCoordinator {
    pub delegate: NoopAgentCoordinator,
    pub execution: std::sync::Arc<talos_store::SqliteExecutionStore>,
    pub probe: std::sync::Arc<counting_storage::JournalProbe>,
}

impl_delegate_agent_coordinator!(JournalCoordinator {
    async fn read_session_execution_state(
        &self,
        context: AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        self.execution.execution_state(&context).await
    }

    async fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        let page = self.execution.read_events(params).await?;
        self.probe.read_events(page.events.len());
        Ok(page)
    }
});
