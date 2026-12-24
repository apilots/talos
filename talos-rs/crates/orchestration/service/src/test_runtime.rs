//! Test composition reuses the production execution journal instead of a product-side writer.
use crate::coordinator::AgentCoordinator;
use agent_protocol::*;
use async_trait::async_trait;
use std::sync::{Arc, Mutex};
use talos_agent::ProviderInstanceKey;
use talos_error::TalosResult;

use crate::agent::message_queue::SessionMessageQueueService;

/// Select one admission or title-delivery fault; consuming it restores healthy delivery.
#[derive(Default)]
pub(crate) enum AdmissionFault {
    #[default]
    None,
    BeforeCommit,
    AfterCommit,
    TitleDeliveryBusy(talos_error::ErrorCode),
}

pub(crate) type TestRuntimeHandle =
    std::sync::OnceLock<crate::agent::automation::test_support::AutomationHarness>;
pub(crate) type TestRuntimeSlot = Arc<TestRuntimeHandle>;

struct DurableCoordinator<P: talos_agent::AgentProvider> {
    runtime: TestRuntimeSlot,
    delegate: Arc<dyn AgentCoordinator>,
    session_gate: crate::turn::session_gate::SessionGate,
    before_gate_release: Option<crate::execution::BeforeGateReleaseHook>,
    engines: Mutex<
        std::collections::HashMap<ProviderInstanceKey, (crate::execution::ExecutionEngine, String)>,
    >,
    provider: P,
    store: Arc<talos_store::SqliteExecutionStore>,
    directory: tempfile::TempDir,
    queue: SessionMessageQueueService,
    config: talos_config::Config,
    admission_fault: Arc<Mutex<AdmissionFault>>,
}
impl<P: talos_agent::AgentProvider> DurableCoordinator<P> {
    fn binder() -> crate::execution::LocalResourceBinder {
        Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }))
    }

    fn session_engine(
        &self,
        session: &AgentSessionContext,
    ) -> (crate::execution::ExecutionEngine, String) {
        self.engine(session.provider_kind, session.bound_agent_id.as_deref())
    }

    fn engine(
        &self,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
    ) -> (crate::execution::ExecutionEngine, String) {
        let key = ProviderInstanceKey::for_session(provider_kind, bound_agent_id);
        self.engines
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_insert_with(|| {
                let fault = self.admission_fault.clone();
                let store = self.store.clone();
                let harness = crate::create_agent_harness(
                    provider_kind,
                    bound_agent_id,
                    self.provider.clone(),
                    self.store.clone(),
                    talos_agent::AgentHarnessServices {
                        generate_title: Some(Arc::new(move |params| {
                            let fault = fault.clone();
                            let store = store.clone();
                            Box::pin(async move {
                                let title_error = {
                                    let mut fault = fault.lock().unwrap();
                                    match &*fault {
                                        AdmissionFault::TitleDeliveryBusy(code) => {
                                            let code = *code;
                                            *fault = AdmissionFault::None;
                                            Some(code)
                                        }
                                        _ => None,
                                    }
                                };
                                if let Some(code) = title_error {
                                    return Err(talos_error::TalosError::new(
                                        code,
                                        "Execution Session maintenance is busy.",
                                    ));
                                }
                                store.read_session_title(&params).await
                            })
                        })),
                        ..Default::default()
                    },
                );
                let config =
                    self.config
                        .clone()
                        .with_runtime_paths(talos_config::TalosPaths::from_home(
                            self.directory.path().to_owned(),
                        ));
                let fault = self.admission_fault.clone();
                let delivery = Arc::new(move |committed| {
                    let mut fault = fault.lock().unwrap();
                    if matches!(
                        (&*fault, committed),
                        (AdmissionFault::BeforeCommit, false) | (AdmissionFault::AfterCommit, true)
                    ) {
                        *fault = AdmissionFault::None;
                        return Err(AgentAdmissionUnconfirmed::wrap(
                            talos_error::TalosError::new(
                                talos_error::ErrorCode::ServiceUnavailable,
                                "Execution queue dispatch disconnected.",
                            ),
                        ));
                    }
                    Ok(())
                });
                let mut engine = crate::execution::ExecutionEngine::new(
                    talos_types::LOCAL_COMPUTER_ID.into(),
                    Arc::new(std::sync::RwLock::new(config)),
                    vec![(key, harness)],
                )
                .with_session_gate(self.session_gate.clone());
                if let Some(hook) = &self.before_gate_release {
                    engine = engine.with_before_gate_release(hook.clone());
                }
                let (engine, peer, runtime) = engine
                    .test_automation_engine(self.queue.clone(), self.store.clone(), delivery)
                    .unwrap();
                let _ = self.runtime.set(runtime);
                (engine, peer)
            })
            .clone()
    }
}
#[async_trait]
impl<P: talos_agent::AgentProvider> AgentCoordinator for DurableCoordinator<P> {
    fn session_gate(&self) -> Option<crate::turn::session_gate::SessionGate> {
        Some(self.session_gate.clone())
    }
    async fn ensure_new_session_eligible(
        &self,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
        user_id: &str,
        target_node_id: Option<&str>,
    ) -> TalosResult<()> {
        self.delegate
            .ensure_new_session_eligible(provider_kind, bound_agent_id, user_id, target_node_id)
            .await
    }
    async fn local_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<Arc<dyn NodeEnvironment>> {
        self.delegate.local_environment(node_id, user_id).await
    }
    async fn session_harness(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.session_engine(session)
            .0
            .harness(&crate::execution::session_instance_key(session))
    }
    async fn read_session_events(
        &self,
        params: AgentSessionEventsParams,
    ) -> TalosResult<AgentSessionEventsResult> {
        self.session_engine(&params.session)
            .0
            .read_session_events_typed(params)
            .await
    }
    async fn read_session_execution_state(
        &self,
        params: AgentSessionContext,
    ) -> TalosResult<Option<SessionExecutionState>> {
        self.session_engine(&params)
            .0
            .read_session_execution_state_typed(params)
            .await
    }
    async fn start(&self, params: AgentRunParams) -> TalosResult<AgentRunExecution> {
        let (engine, peer) = self.session_engine(&params.context.session);
        let mut execution = engine.start_turn(params, &peer, &Self::binder()).await?;
        let fault = std::mem::take(&mut *self.admission_fault.lock().unwrap());
        match fault {
            AdmissionFault::None => {}
            fault @ AdmissionFault::TitleDeliveryBusy(_) => {
                *self.admission_fault.lock().unwrap() = fault;
            }
            AdmissionFault::BeforeCommit => {
                execution.admission.permit = AgentAdmissionPermit::new(async {
                    Err(AgentAdmissionUnconfirmed::wrap(
                        talos_error::TalosError::new(
                            talos_error::ErrorCode::ServiceUnavailable,
                            "Commit delivery disconnected.",
                        ),
                    ))
                });
            }
            AdmissionFault::AfterCommit => {
                let permit = std::mem::replace(
                    &mut execution.admission.permit,
                    AgentAdmissionPermit::new(async { Ok(()) }),
                );
                execution.admission.permit = AgentAdmissionPermit::new(async move {
                    permit.consume().await?;
                    Err(AgentAdmissionUnconfirmed::wrap(
                        talos_error::TalosError::new(
                            talos_error::ErrorCode::ServiceUnavailable,
                            "Execution admission confirmation disconnected.",
                        ),
                    ))
                });
            }
        }
        Ok(execution)
    }
    async fn submit_input(&self, params: AgentInputParams) -> TalosResult<AgentAdmission> {
        let (engine, peer) = self.engine(params.provider_kind, params.bound_agent_id.as_deref());
        engine.submit_turn_input(params, &peer).await
    }
    async fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        let (engine, peer) = self.engine(params.provider_kind, params.bound_agent_id.as_deref());
        engine.interrupt_turn(params, &peer).await
    }
    async fn compact_session(&self, params: AgentContext) -> TalosResult<AgentRunExecution> {
        let (engine, peer) = self.session_engine(&params.session);
        engine
            .compact_session_turn(params, &peer, &Self::binder())
            .await
    }
    async fn clear_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let (engine, peer) = self.session_engine(&params);
        engine.clear_session_history(params, expected, &peer).await
    }
    async fn retire_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let (engine, peer) = self.session_engine(&params);
        engine.retire_session_history(params, expected, &peer).await
    }
    async fn close_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let (engine, peer) = self.session_engine(&params);
        engine
            .close_session_resources(params, expected, &peer)
            .await
    }
    async fn fork_session_history(&self, params: AgentSessionForkParams) -> TalosResult<i64> {
        let (engine, peer) = self.session_engine(&params.source);
        engine.fork_session_history_typed(params, &peer).await
    }
    async fn session_subagents(
        &self,
        root: AgentSessionContext,
        page: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<ChildPage> {
        self.session_engine(&root)
            .0
            .session_subagents_typed(root, page)
            .await
    }
    async fn automation(
        &self,
        context: AgentContext,
        command: AutomationCommand,
    ) -> TalosResult<AutomationReply> {
        let (engine, peer) = self.session_engine(&context.session);
        engine
            .automation_typed(context, &peer, &Self::binder(), command)
            .await
    }
    async fn session_send(
        &self,
        context: AgentContext,
        owner: String,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        let (engine, peer) = self.session_engine(&context.session);
        engine
            .session_send_typed(context, &peer, &Self::binder(), owner, request)
            .await
    }
    async fn message_queue(
        &self,
        context: AgentContext,
        command: QueueCommand,
    ) -> TalosResult<QueueReply> {
        let (engine, peer) = self.session_engine(&context.session);
        engine
            .message_queue_typed(context, &peer, &Self::binder(), command)
            .await
    }
    async fn generate_session_title(
        &self,
        params: AgentSessionTitleParams,
    ) -> TalosResult<Option<AgentSessionTitleResult>> {
        self.session_engine(&params.session)
            .0
            .generate_session_title_typed(params)
            .await
    }
    async fn form_dream_memory(&self, params: DreamMemoryParams) -> TalosResult<DreamMemoryResult> {
        let (engine, peer) = self.session_engine(&params.session);
        engine
            .form_dream_memory_typed(params, &peer, &Self::binder())
            .await
    }
}
pub(crate) async fn durable_with_provider_and_fault_and_queue<P: talos_agent::AgentProvider>(
    pool: sqlx::SqlitePool,
    coordinator: Arc<dyn AgentCoordinator>,
    provider: P,
    admission_fault: Arc<Mutex<AdmissionFault>>,
    queue: SessionMessageQueueService,
    config: talos_config::Config,
    runtime: TestRuntimeSlot,
) -> (
    Arc<dyn AgentCoordinator>,
    Arc<talos_store::SqliteExecutionStore>,
) {
    durable_with_provider_and_gate_hook(
        pool,
        coordinator,
        provider,
        admission_fault,
        queue,
        config,
        runtime,
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn durable_with_provider_and_gate_hook<P: talos_agent::AgentProvider>(
    pool: sqlx::SqlitePool,
    coordinator: Arc<dyn AgentCoordinator>,
    provider: P,
    admission_fault: Arc<Mutex<AdmissionFault>>,
    queue: SessionMessageQueueService,
    config: talos_config::Config,
    runtime: TestRuntimeSlot,
    before_gate_release: Option<crate::execution::BeforeGateReleaseHook>,
    directory_override: Option<tempfile::TempDir>,
) -> (
    Arc<dyn AgentCoordinator>,
    Arc<talos_store::SqliteExecutionStore>,
) {
    let directory = directory_override.unwrap_or_else(|| tempfile::tempdir().unwrap());
    let store = Arc::new(talos_store::test_fixtures::store_from_pool(
        &directory.path().join("talos.db"),
        pool,
    ));
    let session_gate =
        crate::turn::session_gate::SessionGate::new(directory.path().join("execution-admission"));
    (
        Arc::new(DurableCoordinator {
            runtime,
            delegate: coordinator.clone(),
            session_gate,
            before_gate_release,
            engines: Default::default(),
            provider,
            store: store.clone(),
            directory,
            queue,
            config,
            admission_fault,
        }),
        store,
    )
}

/// Write an explicit fixture source into the execution store before projecting its committed page.
pub(crate) async fn seed_execution_events(
    execution: (&dyn AgentCoordinator, &TestRuntimeSlot),
    sessions: &crate::session::SessionService,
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
    let projected =
        seed_execution_events_with_origin(sessions, product, journal, events, continuation, None)
            .await;
    if let Some(identity) = waiting {
        let (coordinator, slot) = execution;
        let scope = journal
            .session_scope(&identity.session_id)
            .await
            .unwrap()
            .unwrap();
        coordinator.session_harness(&scope).await.unwrap();
        slot.get()
            .unwrap()
            .seed_waiting_marker(&identity)
            .await
            .unwrap();
    }
    projected
}

pub(crate) async fn seed_execution_events_with_origin(
    sessions: &crate::session::SessionService,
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
        // Append fixture facts to the admitted execution scope without requesting a handoff.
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

pub(crate) async fn seed_running_turn(
    sessions: &crate::session::SessionService,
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
