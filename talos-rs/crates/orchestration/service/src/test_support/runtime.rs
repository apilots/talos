//! Test composition reuses the production execution journal and `TurnService` directly.
#[cfg(test)]
use agent_protocol::*;
#[cfg(test)]
use std::sync::{Arc, Mutex};
#[cfg(test)]
use talos_agent::ProviderInstanceKey;
#[cfg(test)]
use talos_error::{TalosError, TalosResult};
pub(crate) use talos_harness::test_support::runtime::*;

#[cfg(test)]
use crate::turns::queue::SessionMessageQueueService;

#[cfg(test)]
pub(crate) type TestRuntimeHandle =
    std::sync::OnceLock<crate::test_support::automation::AutomationHarness>;
#[cfg(test)]
pub(crate) type TestRuntimeSlot = Arc<TestRuntimeHandle>;

#[cfg(test)]
pub(crate) fn make_test_harness<P: talos_agent::AgentProvider>(
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
    provider: P,
    store: Arc<talos_store::SqliteExecutionStore>,
    _faults: Arc<TestExecutionFaults>,
) -> Arc<dyn AgentHarness> {
    crate::turns::create_agent_harness(
        provider_kind,
        bound_agent_id,
        provider,
        store,
        talos_agent::AgentHarnessServices::default(),
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execution_capabilities_with_provider<P: talos_agent::AgentProvider>(
    pool: sqlx::SqlitePool,
    provider: P,
    admission_fault: Arc<Mutex<AdmissionFault>>,
    queue: SessionMessageQueueService,
    config: talos_config::Config,
    environment: Option<Arc<dyn NodeEnvironment>>,
    before_gate_release: Option<crate::turns::BeforeGateReleaseHook>,
    directory_override: Option<tempfile::TempDir>,
) -> (
    crate::turns::ExecutionCapabilities,
    Arc<talos_store::SqliteExecutionStore>,
    Arc<TestExecutionFaults>,
) {
    let directory = Arc::new(directory_override.unwrap_or_else(|| tempfile::tempdir().unwrap()));
    let store = Arc::new(talos_store::test_fixtures::store_from_pool(
        &directory.path().join("talos.db"),
        pool,
    ));
    let runtime_config = config
        .clone()
        .with_runtime_paths(talos_config::TalosPaths::from_home(
            directory.path().to_owned(),
        ));
    let config_lock = Arc::new(std::sync::RwLock::new(runtime_config.clone()));
    let worktrees = Arc::new(crate::workspace::WorktreeService::new(
        store.clone(),
        runtime_config.talos_paths().talos_home.clone(),
    ));
    let session_gate =
        crate::turns::session_gate::SessionGate::new(directory.path().join("execution-admission"));
    let queue_fault = admission_fault.clone();
    let queue_delivery: Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync> =
        Arc::new(move |committed| {
            let mut fault = queue_fault.lock().unwrap();
            if matches!(
                (&*fault, committed),
                (AdmissionFault::BeforeCommit, false) | (AdmissionFault::AfterCommit, true)
            ) {
                *fault = AdmissionFault::None;
                return Err(AgentAdmissionUnconfirmed::wrap(TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "Execution queue dispatch disconnected.",
                )));
            }
            Ok(())
        });
    let faults = Arc::new(TestExecutionFaults {
        admission_fault,
        queue_delivery: Some(queue_delivery),
        before_gate_release,
        read_state_fault: None,
        clear_fault: None,
        pause_read_state: None,
        pause_delivery: None,
        pause_fork: None,
        _directory: Some(directory.clone()),
    });
    let kinds = [
        talos_types::AgentProviderKind::Kernel,
        talos_types::AgentProviderKind::Codex,
        talos_types::AgentProviderKind::Claude,
        talos_types::AgentProviderKind::Pi,
        talos_types::AgentProviderKind::Antigravity,
    ];
    let mut harnesses = kinds
        .into_iter()
        .map(|kind| {
            let key = ProviderInstanceKey::Shared(kind);
            let harness =
                make_test_harness(kind, None, provider.clone(), store.clone(), faults.clone());
            (key, harness)
        })
        .collect::<Vec<_>>();
    if let Ok(definitions) = talos_agent::AgentDefinitionLoader::load(&config.agent) {
        for definition in definitions {
            if definition.enabled {
                let key = ProviderInstanceKey::Agent(definition.id.clone());
                let harness = make_test_harness(
                    definition.provider_kind(),
                    Some(definition.id.as_str()),
                    provider.clone(),
                    store.clone(),
                    faults.clone(),
                );
                harnesses.push((key, harness));
            }
        }
    }
    let environment = environment.unwrap_or_else(|| {
        Arc::new(
            crate::computer::Manager::new(config_lock.clone(), Some(std::env::temp_dir()))
                .with_worktrees(worktrees.clone()),
        )
    });
    let peer_id = uuid::Uuid::new_v4().to_string();
    let capabilities = crate::turns::ExecutionCapabilities::from_test_fixture(
        crate::turns::TestExecutionCapabilities {
            execution_store: Some(store.clone()),
            harnesses: Some(crate::agents::InstanceHarnesses::new(harnesses)),
            config: Some(config_lock),
            worktrees: Some(worktrees),
            session_gate: Some(session_gate),
            environment: Some(environment),
            peer_id: Some(peer_id),
            message_queue: Some(queue),
            test_faults: Some(faults.clone()),
            ..Default::default()
        },
    );
    (capabilities, store, faults)
}

/// Write an explicit fixture source into the execution store before projecting its committed page.
#[cfg(test)]
pub(crate) async fn seed_execution_events(
    turns: &crate::turns::TurnService,
    product: &talos_store::session::SqliteSessionStore,
    journal: &talos_store::SqliteExecutionStore,
    events: Vec<talos_agent_api::AgentEvent>,
    continuation: Option<talos_agent_api::AgentContinuationRef>,
) -> Vec<talos_store::session::AgentEventRecord> {
    let waiting = events
        .last()
        .filter(|event| {
            matches!(
                event.payload,
                talos_agent_api::AgentEventPayload::WaitingForInput(_)
            )
        })
        .map(|event| event.identity.clone());
    let projected = seed_execution_events_with_origin(
        &turns.sessions,
        product,
        journal,
        events,
        continuation,
        None,
    )
    .await;
    if let Some(identity) = waiting {
        let peer = turns
            .core
            .peer_id()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        turns
            .core
            .seed_waiting_marker(&identity, &peer)
            .await
            .unwrap();
    }
    projected
}

#[cfg(test)]
pub(crate) async fn seed_execution_events_with_origin(
    sessions: &crate::sessions::SessionService,
    _product: &talos_store::session::SqliteSessionStore,
    journal: &talos_store::SqliteExecutionStore,
    events: Vec<talos_agent_api::AgentEvent>,
    continuation: Option<talos_agent_api::AgentContinuationRef>,
    origin: Option<talos_types::AutomationTurnOrigin>,
) -> Vec<talos_store::session::AgentEventRecord> {
    let identity = events
        .first()
        .expect("Execution fixture events")
        .identity
        .clone();
    let session = sessions
        .load_record(&identity.session_id)
        .await
        .unwrap()
        .unwrap();
    let context = async {
        sessions
            .build_agent_context(&session, identity.clone())
            .await
            .unwrap()
    };
    let scope = seed_journal(journal, context, events, continuation, origin).await;
    let mut projected = Vec::new();
    let mut after = talos_store::test_fixtures::delivery_cursor(journal, &identity.session_id)
        .await
        .unwrap();
    loop {
        let page = journal
            .read_events(AgentSessionEventsParams {
                session: scope.clone(),
                after_cursor: after.clone(),
                limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
            })
            .await
            .unwrap();
        let more = page.has_more;
        talos_store::test_fixtures::acknowledge(journal, &page)
            .await
            .unwrap();
        projected.extend(page.events.into_iter().map(|fact| {
            talos_store::session::AgentEventRecord {
                event_seq: fact.cursor.offset,
                persisted_at: fact.event.occurred_at,
                event: fact.event,
            }
        }));
        after = Some(page.next_cursor);
        if !more {
            break;
        }
    }
    projected
}

#[cfg(test)]
pub(crate) async fn seed_journal(
    journal: &talos_store::SqliteExecutionStore,
    context: impl std::future::Future<Output = AgentContext>,
    events: Vec<talos_agent_api::AgentEvent>,
    continuation: Option<talos_agent_api::AgentContinuationRef>,
    origin: Option<talos_types::AutomationTurnOrigin>,
) -> AgentSessionContext {
    let identity = events[0].identity.clone();
    let existing = journal.checkpoint(&identity).await.unwrap();
    let last_sequence = existing.as_ref().map(|checkpoint| checkpoint.last_sequence);
    let mut reducer = match existing {
        Some(checkpoint) => {
            agent_protocol::AgentEventReducer::from_checkpoint(identity.clone(), checkpoint)
                .unwrap()
        }
        None => agent_protocol::AgentEventReducer::new(identity.clone()),
    };
    let (split, scope) = if last_sequence.is_none() {
        let context = context.await;
        let (index, input) = events
            .iter()
            .enumerate()
            .find_map(|(index, event)| match &event.payload {
                talos_agent_api::AgentEventPayload::MessageCompleted(message)
                    if message.role == talos_agent_api::AgentMessageRole::User =>
                {
                    Some((index + 1, message.clone()))
                }
                _ => None,
            })
            .expect("Execution fixture admission input");
        let admission = events[..index].to_vec();
        for event in &admission {
            reducer.apply(event.clone()).unwrap();
        }
        journal
            .admit(
                &context.session,
                &agent_protocol::AgentExecutionCommand::Run {
                    params: Box::new(AgentRunParams {
                        agent_origin: None,
                        session_input: None,
                        subagent_limit: None,
                        context: context.clone(),
                        input,
                        command: None,
                        automation_origin: origin,
                        intent: agent_protocol::AgentRunIntent::Start,
                    }),
                },
                admission,
                &reducer.checkpoint(),
            )
            .await
            .unwrap();
        (index, context.session)
    } else {
        (
            0,
            journal
                .session_scope(&identity.session_id)
                .await
                .unwrap()
                .unwrap(),
        )
    };
    for event in events
        .into_iter()
        .skip(split)
        .filter(|event| last_sequence.is_none_or(|last| event.sequence > last))
    {
        reducer.apply(event.clone()).unwrap();
        let settlement = match &event.payload {
            talos_agent_api::AgentEventPayload::WaitingForInput(_) => {
                journal
                    .record_waiting_continuation(
                        &scope,
                        &identity,
                        event.sequence,
                        continuation
                            .as_ref()
                            .expect("Execution fixture waiting continuation"),
                    )
                    .await
                    .unwrap();
                Some(agent_protocol::AgentExecutionSettlement::WaitingForInput {
                    metrics: reducer.checkpoint().metrics.clone(),
                })
            }
            payload if payload.is_terminal() => {
                Some(agent_protocol::AgentExecutionSettlement::Finished {
                    missing_registration: None,
                    memory_usage: vec![],
                    metrics: reducer.checkpoint().metrics.clone(),
                })
            }
            _ => None,
        };
        journal
            .append(&scope, vec![event], &reducer.checkpoint(), settlement)
            .await
            .unwrap();
    }
    scope
}

#[cfg(test)]
pub(crate) async fn seed_running_turn(
    sessions: &crate::sessions::SessionService,
    product: &talos_store::session::SqliteSessionStore,
    journal: &talos_store::SqliteExecutionStore,
    identity: talos_agent_api::AgentTurnRef,
    message: talos_agent_api::AgentMessage,
) {
    seed_execution_events_with_origin(
        sessions,
        product,
        journal,
        crate::test_support::canonical_user_admission(identity, message, 1, true),
        None,
        None,
    )
    .await;
}
