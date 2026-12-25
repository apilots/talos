#![cfg_attr(any(test, feature = "test-support"), allow(dead_code))]
#[cfg(test)]
pub(crate) mod automation;
pub mod config;
#[cfg(test)]
pub(crate) mod counting_storage;
pub mod harness;
#[cfg(test)]
pub(crate) mod recording_provider;
pub(crate) mod runtime;
#[cfg(test)]
pub(crate) mod service_fixture;
pub mod turn;

pub async fn retain_session_title<F, Fut>(
    history: &talos_store::SqliteExecutionStore,
    locks: &agent_protocol::KeyedLocks,
    params: &agent_protocol::AgentSessionTitleParams,
    generate: F,
) -> talos_error::TalosResult<Option<agent_protocol::AgentSessionTitleResult>>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<
        Output = talos_error::TalosResult<Option<agent_protocol::AgentSessionTitleResult>>,
    >,
{
    crate::sessions::title::retain_session_title(history, locks, params, generate).await
}

pub async fn session_title_from_user_input(
    history: &talos_store::SqliteExecutionStore,
    params: &agent_protocol::AgentSessionTitleParams,
) -> talos_error::TalosResult<Option<agent_protocol::AgentSessionTitleResult>> {
    crate::sessions::title::from_user_input(history, params).await
}

pub async fn replay_admitted_run(
    store: &std::sync::Arc<talos_store::SqliteExecutionStore>,
    config: Option<&std::sync::RwLock<talos_config::Config>>,
    native_sessions: bool,
    params: agent_protocol::AgentRunParams,
) -> talos_error::TalosResult<Option<agent_protocol::AgentRunExecution>> {
    crate::turns::replay_admitted_run(store, config, native_sessions, params).await
}

pub async fn fork_execution_history(
    store: &talos_store::SqliteExecutionStore,
    harness: Option<&dyn agent_protocol::AgentHarness>,
    source: agent_protocol::AgentSessionContext,
    target: agent_protocol::AgentSessionContext,
    at_turn_id: &str,
) -> talos_error::TalosResult<i64> {
    crate::turns::fork_execution_history(store, harness, source, target, at_turn_id).await
}

pub fn reserve_new_turn_ingress(
    service: &crate::TalosService,
    identity: &talos_agent_api::AgentTurnRef,
) -> talos_error::TalosResult<impl Send> {
    reserve_session_gate(service.turns.session_gate(), identity)
}

pub fn reserve_session_gate(
    gate: &crate::turns::SessionGate,
    identity: &talos_agent_api::AgentTurnRef,
) -> talos_error::TalosResult<impl Send> {
    gate.reserve_turn_ingress(identity, crate::turns::session_gate::RunAdmission::NewTurn)
}

pub fn is_session_reserved(service: &crate::TalosService, session_id: &str) -> bool {
    service.turns.session_gate().is_reserved(session_id)
}

#[cfg(test)]
pub(crate) use unit_helpers::*;

#[cfg(test)]
mod unit_helpers {
    use std::path::Path;
    pub(crate) use talos_store::test_support::{
        last_projected_event, test_session_record, DeliveryCommit, ProjectTestEvents,
        TestExecutionEvents,
    };

    use sqlx::SqlitePool;
    use talos_agent_api::{
        AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlockCompleted,
        AgentMessageBlockStarted, AgentMessageBlockStatus, AgentMessageStarted, AgentMessageStatus,
        AgentUserContent, AgentUserInput,
    };
    use talos_store::session::SessionStore;

    pub(crate) async fn run_test_migrations(pool: &SqlitePool) {
        let migration_dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
        talos_store::migration::run_migrations(pool, &migration_dir)
            .await
            .expect("test migrations should run");
    }

    pub(crate) fn start_turn_request(
        session_id: &str,
        text: &str,
    ) -> talos_types::StartTurnRequest {
        talos_types::StartTurnRequest {
            provider_kind: Some(talos_types::AgentProviderKind::Kernel),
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

    pub(crate) async fn publish_test_notice(
        store: &talos_store::session::SqliteSessionStore,
        events: &crate::TimelineEventService,
        notice: talos_agent_api::TimelineSystemNotice,
        key: Option<String>,
    ) -> talos_agent_api::TimelineEvent {
        let scope = events
            .history_source(&notice.identity.session_id)
            .await
            .unwrap();
        let journal = store.test_journal().await;
        let generation = journal
            .execution
            .history_generation(&scope)
            .await
            .unwrap()
            .unwrap_or_default();
        talos_store::test_fixtures::seed_events(
            &journal.execution,
            &scope.session_id,
            generation,
            &[],
        )
        .await
        .unwrap();
        let mut reply = journal
            .timeline(
                &scope.session_id,
                generation,
                agent_protocol::SessionTimelineRequest {
                    notice_key: key,
                    notice_json: Some(serde_json::to_string(&notice).unwrap()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let row = reply.positions.pop().unwrap();
        let stored: talos_agent_api::TimelineSystemNotice =
            serde_json::from_str(row.notice_json.as_deref().unwrap()).unwrap();
        let event = crate::timeline::mapping::map_timeline_record(
            talos_store::session::TimelineEventRecord {
                event_seq: row.event_seq,
                persisted_at: row.persisted_at,
                event: talos_agent_api::TimelineEventPayload::SystemNotice(stored),
            },
        );
        if reply.inserted {
            events.broadcast_committed(event.clone());
        }
        event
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

    /// Reuse a real execution environment with deterministic fixture config and host paths.
    pub(crate) async fn test_environment_capabilities(
        config: talos_types::TalosConfig,
    ) -> (
        crate::turns::ExecutionCapabilities,
        tempfile::TempDir,
        std::sync::Arc<talos_store::SqliteExecutionStore>,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            talos_store::SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
                .await
                .unwrap(),
        );
        let worktrees = std::sync::Arc::new(crate::workspace::WorktreeService::new(
            store.clone(),
            config.talos_paths().talos_home.clone(),
        ));
        let environment = std::sync::Arc::new(
            crate::computer::Manager::new(
                std::sync::Arc::new(std::sync::RwLock::new(config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_execution_history(store.clone())
            .with_worktrees(worktrees.clone()),
        );
        let mut capabilities = crate::turns::ExecutionCapabilities::with_environment(environment);
        let fixture = capabilities.test_fixture_mut();
        fixture.worktrees = Some(worktrees);
        fixture.execution_store = Some(store.clone());
        fixture.management_targets = Some(std::sync::Arc::new(
            talos_types::AgentProviderKind::ALL
                .into_iter()
                .map(talos_agent::ProviderInstanceKey::Shared)
                .collect(),
        ));
        (capabilities, directory, store)
    }

    pub(crate) async fn session_service(
        store: std::sync::Arc<dyn talos_store::session::SessionStore>,
        projects: std::sync::Arc<dyn talos_store::project::ProjectStore>,
        config: talos_types::TalosConfig,
    ) -> (crate::sessions::SessionService, tempfile::TempDir) {
        let (capabilities, directory, _) = test_environment_capabilities(config).await;
        (
            crate::sessions::SessionService::new(store, projects, None, &capabilities),
            directory,
        )
    }
}
