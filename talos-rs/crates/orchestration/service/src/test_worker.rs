//! Test composition reuses the production Worker journal instead of a product-side writer.
use agent_protocol::*;
use async_trait::async_trait;
use std::sync::{Arc, Mutex};
use talos_coordinator::{AgentCoordinator, AgentSelectionParams};
use talos_error::TalosResult;
use talos_store::session::AgentExecutionStore;
use talos_worker::agent::message_queue::SessionMessageQueueService;

/// Select one admission or title-delivery fault; consuming it restores healthy delivery.
#[derive(Default)]
pub(crate) enum AdmissionFault {
    #[default]
    None,
    BeforeCommit,
    AfterCommit,
    TitleDeliveryBusy(talos_error::ErrorCode),
}

pub(crate) type WorkerHandle =
    std::sync::OnceLock<talos_worker::agent::automation::test_support::AutomationWorker>;
pub(crate) type WorkerSlot = Arc<WorkerHandle>;

fn worker_paths() -> &'static Mutex<std::collections::HashMap<usize, std::path::PathBuf>> {
    static PATHS: std::sync::OnceLock<Mutex<std::collections::HashMap<usize, std::path::PathBuf>>> =
        std::sync::OnceLock::new();
    PATHS.get_or_init(Default::default)
}

/// Locate the durable test database for fault injection.
pub(crate) fn worker_database_path(
    store: &Arc<talos_agent_store::WorkerExecutionStore>,
) -> std::path::PathBuf {
    worker_paths().lock().unwrap()[&(Arc::as_ptr(store) as usize)].clone()
}

struct DurableCoordinator<P: talos_agent::AgentProvider> {
    worker: WorkerSlot,
    delegate: Arc<dyn AgentCoordinator>,
    harnesses: Mutex<std::collections::HashMap<String, Arc<dyn AgentHarness>>>,
    provider: P,
    store: Arc<talos_agent_store::WorkerExecutionStore>,
    directory: tempfile::TempDir,
    queue: Option<(SessionMessageQueueService, talos_config::Config)>,
    admission_fault: Arc<Mutex<AdmissionFault>>,
}
impl<P: talos_agent::AgentProvider> Drop for DurableCoordinator<P> {
    fn drop(&mut self) {
        worker_paths()
            .lock()
            .unwrap()
            .remove(&(Arc::as_ptr(&self.store) as usize));
    }
}
impl<P: talos_agent::AgentProvider> DurableCoordinator<P> {
    fn harness(&self, agent_id: &str) -> Arc<dyn AgentHarness> {
        self.harnesses
            .lock()
            .unwrap()
            .entry(agent_id.to_owned())
            .or_insert_with(|| {
                let fault = self.admission_fault.clone();
                let store = self.store.clone();
                let harness = talos_agent::create_agent_harness(
                    agent_id.to_owned(),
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
                                        "Worker Session maintenance is busy.",
                                    ));
                                }
                                store.read_session_title(&params).await
                            })
                        })),
                        ..Default::default()
                    },
                );
                let Some((queue, config)) = &self.queue else {
                    return harness;
                };
                let config =
                    config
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
                                "Worker queue dispatch disconnected.",
                            ),
                        ));
                    }
                    Ok(())
                });
                let (client, runtime) = talos_worker::WorkerExecution::new(
                    "embedded".into(),
                    Arc::new(std::sync::RwLock::new(config)),
                    vec![(agent_id.to_owned(), harness)],
                )
                .test_automation_harness(
                    agent_id.to_owned(),
                    queue.clone(),
                    self.store.clone(),
                    delivery,
                )
                .unwrap();
                let _ = self.worker.set(runtime);
                client
            })
            .clone()
    }
}
#[async_trait]
impl<P: talos_agent::AgentProvider> AgentCoordinator for DurableCoordinator<P> {
    async fn resolve_agent(&self, params: AgentSelectionParams) -> TalosResult<String> {
        self.delegate.resolve_agent(params).await
    }
    async fn select_execution_node(
        &self,
        agent_id: &str,
        user_id: &str,
        preferred: Option<&str>,
    ) -> TalosResult<String> {
        self.delegate
            .select_execution_node(agent_id, user_id, preferred)
            .await
    }
    async fn worker_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<Arc<dyn WorkerEnvironment>> {
        self.delegate.worker_environment(node_id, user_id).await
    }
    async fn session_harness(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        Ok(self.harness(&session.agent_id))
    }
    async fn read_session_events(
        &self,
        params: AgentSessionEventsParams,
    ) -> TalosResult<AgentSessionEventsResult> {
        self.harness(&params.session.agent_id)
            .read_session_events(params)
            .await
    }
    async fn read_session_execution_state(
        &self,
        params: AgentSessionContext,
    ) -> TalosResult<Option<SessionExecutionState>> {
        self.harness(&params.agent_id)
            .read_session_execution_state(params)
            .await
    }
    async fn start(&self, params: AgentRunParams) -> TalosResult<AgentRunExecution> {
        let mut execution = self
            .harness(&params.context.session.agent_id)
            .start(params)
            .await?;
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
                            "Worker admission confirmation disconnected.",
                        ),
                    ))
                });
            }
        }
        Ok(execution)
    }
    async fn submit_input(&self, params: AgentInputParams) -> TalosResult<AgentAdmission> {
        self.harness(&params.agent_id).submit_input(params).await
    }
    async fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        self.harness(&params.agent_id).interrupt(params).await
    }
    async fn compact_session(&self, params: AgentContext) -> TalosResult<AgentRunExecution> {
        self.harness(&params.session.agent_id)
            .compact_session(params)
            .await
    }
    async fn clear_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.harness(&params.agent_id)
            .clear_session(params, expected)
            .await
    }
    async fn retire_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.harness(&params.agent_id)
            .retire_session(params, expected)
            .await
    }
    async fn close_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.harness(&params.agent_id)
            .close_session(params, expected)
            .await
    }
}
pub(crate) async fn durable_with_provider_and_fault<P: talos_agent::AgentProvider>(
    coordinator: Arc<dyn AgentCoordinator>,
    provider: P,
    admission_fault: Arc<Mutex<AdmissionFault>>,
) -> (
    Arc<dyn AgentCoordinator>,
    Arc<talos_agent_store::WorkerExecutionStore>,
) {
    durable_worker(
        coordinator,
        provider,
        admission_fault,
        None,
        Default::default(),
    )
    .await
}

pub(crate) async fn durable_with_provider_and_fault_and_queue<P: talos_agent::AgentProvider>(
    coordinator: Arc<dyn AgentCoordinator>,
    provider: P,
    admission_fault: Arc<Mutex<AdmissionFault>>,
    queue: SessionMessageQueueService,
    config: talos_config::Config,
    worker: WorkerSlot,
) -> (
    Arc<dyn AgentCoordinator>,
    Arc<talos_agent_store::WorkerExecutionStore>,
) {
    durable_worker(
        coordinator,
        provider,
        admission_fault,
        Some((queue, config)),
        worker,
    )
    .await
}

async fn durable_worker<P: talos_agent::AgentProvider>(
    coordinator: Arc<dyn AgentCoordinator>,
    provider: P,
    admission_fault: Arc<Mutex<AdmissionFault>>,
    queue: Option<(SessionMessageQueueService, talos_config::Config)>,
    worker: WorkerSlot,
) -> (
    Arc<dyn AgentCoordinator>,
    Arc<talos_agent_store::WorkerExecutionStore>,
) {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    worker_paths().lock().unwrap().insert(
        Arc::as_ptr(&store) as usize,
        directory.path().join("worker.sqlite"),
    );
    (
        Arc::new(DurableCoordinator {
            worker,
            delegate: coordinator.clone(),
            harnesses: Default::default(),
            provider,
            store: store.clone(),
            directory,
            queue,
            admission_fault,
        }),
        store,
    )
}

/// Write an explicit fixture source into the Worker before projecting its committed page.
pub(crate) async fn seed_worker_events(
    worker: (&dyn AgentCoordinator, &WorkerSlot),
    sessions: &crate::session::SessionService,
    product: &talos_store::session::DatabaseSessionStore,
    journal: &talos_agent_store::WorkerExecutionStore,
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
        seed_worker_events_with_origin(sessions, product, journal, events, continuation, None)
            .await;
    if let Some(identity) = waiting {
        let (coordinator, slot) = worker;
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

pub(crate) async fn seed_worker_events_with_origin(
    sessions: &crate::session::SessionService,
    product: &talos_store::session::DatabaseSessionStore,
    journal: &talos_agent_store::WorkerExecutionStore,
    events: Vec<talos_agent_api::AgentEvent>,
    continuation: Option<talos_agent_api::AgentContinuationRef>,
    origin: Option<talos_types::AutomationTurnOrigin>,
) -> Vec<talos_store::session::AgentEventRecord> {
    let identity = events
        .first()
        .expect("Worker fixture events")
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
    let mut after = product
        .worker_event_cursor(&identity.session_id)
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
        let commit = product
            .project_worker_events(talos_store::session::WorkerProjectionParams {
                execution_node_id: session.execution_node_id.clone(),
                session_id: identity.session_id.clone(),
                after_cursor: after,
                page,
            })
            .await
            .unwrap();
        projected.extend(commit.events);
        after = Some(commit.cursor);
        if !more {
            break;
        }
    }
    projected
}

pub(crate) async fn seed_journal(
    journal: &talos_agent_store::WorkerExecutionStore,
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
            .expect("Worker fixture admission input");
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
        // Append fixture facts to the admitted Worker scope without requesting a handoff.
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
                            .expect("Worker fixture waiting continuation"),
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

pub(crate) async fn seed_running_worker(
    sessions: &crate::session::SessionService,
    product: &talos_store::session::DatabaseSessionStore,
    journal: &talos_agent_store::WorkerExecutionStore,
    identity: talos_agent_api::AgentTurnRef,
    message: talos_agent_api::AgentMessage,
) {
    seed_worker_events_with_origin(
        sessions,
        product,
        journal,
        crate::test_support::canonical_user_admission(identity, message, 1, true),
        None,
        None,
    )
    .await;
}
