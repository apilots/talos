use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent_protocol::{
    AgentContext, AgentInputParams, AgentRunExecution, AgentRunParams, AgentRunSettlement,
};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_coordinator::AgentCoordinator;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{AgentExecutionStore, CommandLease};
use tokio::sync::{oneshot, watch};

use crate::timeline::TimelineEventService;

mod execution_task;
mod notice;
mod timeline_writer;
mod worker_projection;

#[derive(Clone)]
struct ActiveTimelineStream {
    admitted_through: u64,
    identity: AgentTurnRef,
    session: agent_protocol::AgentSessionContext,
    terminal_commit_tx: watch::Sender<bool>,
}

#[derive(Clone)]
enum LiveExecution {
    Admitting(AgentTurnRef),
    Running(Box<ActiveTimelineStream>),
    Maintenance { operation_id: String },
}

impl LiveExecution {
    fn matches_turn(&self, identity: &AgentTurnRef) -> bool {
        match self {
            Self::Admitting(active) => active == identity,
            Self::Running(active) => active.identity == *identity,
            Self::Maintenance { .. } => false,
        }
    }
}

pub(crate) struct SessionMaintenanceGuard {
    active: Arc<Mutex<HashMap<String, LiveExecution>>>,
    session_id: String,
    operation_id: String,
}

impl Drop for SessionMaintenanceGuard {
    fn drop(&mut self) {
        let mut active = self.active.lock().expect("active Timeline stream lock");
        if active.get(&self.session_id).is_some_and(|execution| {
            matches!(
                execution,
                LiveExecution::Maintenance { operation_id, .. }
                    if operation_id == &self.operation_id
            )
        }) {
            active.remove(&self.session_id);
        }
    }
}

/// Product execution projection driver. The Worker commits execution facts
/// before admission returns; this driver materializes them for product policy.
#[derive(Clone)]
pub(crate) struct AgentExecutionDriver {
    // Shared only with the sibling turn policy; assembly owns their identity.
    pub(super) coordinator: Arc<dyn AgentCoordinator>,
    pub(super) execution_store: Arc<dyn AgentExecutionStore>,
    pub(super) event_service: Arc<TimelineEventService>,
    pub(super) sessions: Arc<crate::session::SessionService>,
    active: Arc<Mutex<HashMap<String, LiveExecution>>>,
    delivery_tasks: tokio_util::task::TaskTracker,
    remote_observation_stop: tokio_util::sync::CancellationToken,
    pub(super) child_observer: Arc<std::sync::OnceLock<std::sync::Weak<super::TurnService>>>,
}

impl AgentExecutionDriver {
    pub(crate) fn begin_delivery_drain(&self) {
        self.remote_observation_stop.cancel();
        self.delivery_tasks.close();
    }

    pub(super) fn delivery_is_stopping(&self) -> bool {
        self.remote_observation_stop.is_cancelled()
    }

    fn ensure_accepting(&self) -> TalosResult<()> {
        if self.delivery_is_stopping() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Product execution delivery is stopping.",
            ));
        }
        Ok(())
    }

    pub(super) fn track_admission(
        &self,
    ) -> TalosResult<tokio_util::task::task_tracker::TaskTrackerToken> {
        self.ensure_accepting()?;
        let admission = self.delivery_tasks.token();
        self.ensure_accepting()?;
        Ok(admission)
    }

    pub(crate) async fn drain_delivery(&self) {
        self.begin_delivery_drain();
        self.delivery_tasks.wait().await;
    }

    pub(super) fn delivery_stop(&self) -> tokio_util::sync::CancellationToken {
        self.remote_observation_stop.clone()
    }

    pub(super) fn observation_stop(
        &self,
        execution_node_id: &str,
    ) -> tokio_util::sync::CancellationToken {
        if execution_node_id == "embedded" {
            tokio_util::sync::CancellationToken::new()
        } else {
            self.remote_observation_stop.clone()
        }
    }

    pub(crate) fn spawn_delivery(
        &self,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.delivery_tasks.spawn(future);
    }

    pub(crate) fn has_live_execution(&self, session_id: &str) -> bool {
        self.active
            .lock()
            .expect("execution lock")
            .contains_key(session_id)
    }

    pub(super) async fn publish_active_turn(&self, session_id: &str) -> TalosResult<()> {
        self.event_service.publish_active_turn(session_id).await
    }
    pub(crate) fn new(
        coordinator: Arc<dyn AgentCoordinator>,
        execution_store: Arc<dyn AgentExecutionStore>,
        event_service: Arc<TimelineEventService>,
        sessions: Arc<crate::session::SessionService>,
    ) -> Self {
        Self {
            coordinator,
            execution_store,
            event_service,
            sessions,
            active: Arc::new(Mutex::new(HashMap::new())),
            delivery_tasks: tokio_util::task::TaskTracker::new(),
            remote_observation_stop: tokio_util::sync::CancellationToken::new(),
            child_observer: Default::default(),
        }
    }

    /// Reconcile an original in-flight identity before returning a duplicate reservation.
    /// Fresh submissions do not contact a sleeping Worker before the wake policy runs.
    pub(crate) async fn reserve_command(
        &self,
        params: talos_store::session::CommandReservation,
    ) -> TalosResult<talos_store::session::IdempotencyReservation> {
        let reservation = self.execution_store.reserve_command(params.clone()).await?;
        let reconcile = match &reservation {
            talos_store::session::IdempotencyReservation::InProgress => true,
            talos_store::session::IdempotencyReservation::Reserved(lease) => lease.reclaimed,
            talos_store::session::IdempotencyReservation::Completed(_) => false,
        };
        if !reconcile {
            return Ok(reservation);
        }
        let record = self
            .sessions
            .load_record(&params.session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::SessionNotFound, "Session is unavailable.")
            })?;
        let scope = self.sessions.build_agent_session_context(&record).await?;
        self.project_worker(&scope).await?;
        let current = self.execution_store.reserve_command(params).await?;
        if matches!(
            reservation,
            talos_store::session::IdempotencyReservation::Reserved(_)
        ) && current == talos_store::session::IdempotencyReservation::InProgress
        {
            Ok(reservation)
        } else {
            Ok(current)
        }
    }

    pub(crate) async fn start(
        &self,
        identity: AgentTurnRef,
        execution_node_id: &str,
        prepare: impl std::future::Future<Output = TalosResult<AgentRunParams>>,
        command: Option<CommandLease>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.begin_admission(identity.clone()).await?;
        let mut params = match prepare.await {
            Ok(params) => params,
            Err(error) => {
                self.remove_live_execution(&identity);
                return Err(error);
            }
        };
        params.command = command.as_ref().map(command_identity);
        let scope = params.context.session.clone();
        let execution = match self.coordinator.start(params).await {
            Ok(execution) => execution,
            Err(error) => {
                self.remove_live_execution(&identity);
                return Err(error);
            }
        };
        self.ingest_admission(identity, execution_node_id, execution, scope)
            .await
    }

    /// Run one Provider Session maintenance operation through the canonical
    /// Service commit and publication path. The outer result is delivery;
    /// a delivered terminal failure still needs product settlement.
    pub(crate) async fn compact(
        &self,
        execution_node_id: &str,
        context: AgentContext,
    ) -> TalosResult<TalosResult<()>> {
        let identity = context.identity();
        self.begin_admission(identity.clone()).await?;
        let execution = match self.coordinator.compact_session(context.clone()).await {
            Ok(execution) => execution,
            Err(error) => {
                self.remove_live_execution(&identity);
                return Err(error);
            }
        };
        let [_started] = execution.admission.events.as_slice() else {
            self.remove_live_execution(&identity);
            return Err(TalosError::internal(
                "Agent compaction admission must contain one TurnStarted event",
            ));
        };
        let completion = self
            .ingest_admission(
                identity,
                execution_node_id,
                execution,
                context.session.clone(),
            )
            .await?;
        let settlement = completion.await.map_err(|error| {
            TalosError::internal_with_source(
                "Agent compaction writer stopped before reporting its result",
                error,
            )
        })??;
        match settlement {
            AgentRunSettlement::Finished { event, result, .. } => match event.payload {
                AgentEventPayload::TurnCompleted(_) | AgentEventPayload::TurnFailed(_) => {
                    Ok(result)
                }
                _ => Err(TalosError::internal(
                    "Agent compaction settled with a nonterminal event",
                )),
            },
            AgentRunSettlement::WaitingForInput { .. } => Err(TalosError::new(
                ErrorCode::ContextCompactionFailed,
                "Agent compaction cannot wait for User input.",
            )),
        }
    }

    pub(crate) fn terminal_commit_waiter(
        &self,
        identity: &AgentTurnRef,
    ) -> Option<watch::Receiver<bool>> {
        self.active
            .lock()
            .expect("active Timeline stream lock")
            .get(&identity.session_id)
            .and_then(|execution| match execution {
                LiveExecution::Running(active) if active.identity == *identity => {
                    Some(active.terminal_commit_tx.subscribe())
                }
                LiveExecution::Admitting(_)
                | LiveExecution::Running(_)
                | LiveExecution::Maintenance { .. } => None,
            })
    }

    #[cfg(test)]
    pub(crate) fn has_active_turn(&self, identity: &AgentTurnRef) -> bool {
        self.active
            .lock()
            .expect("active Timeline stream lock")
            .get(&identity.session_id)
            .is_some_and(|execution| execution.matches_turn(identity))
    }

    pub(crate) async fn wait_for_terminal_commit(
        mut waiter: watch::Receiver<bool>,
    ) -> TalosResult<()> {
        loop {
            if *waiter.borrow_and_update() {
                return Ok(());
            }
            waiter.changed().await.map_err(|_| {
                TalosError::internal(
                    "Agent Timeline writer stopped before terminal settlement became durable",
                )
            })?;
        }
    }

    /// The Worker checks the exact running Turn for both autonomous and client starts.
    pub(crate) async fn admit_running_input(
        &self,
        session: &talos_store::session::SessionRecord,
        params: AgentInputParams,
    ) -> TalosResult<()> {
        self.ensure_accepting()?;
        let scope = self.sessions.build_agent_session_context(session).await?;
        let identity = params.identity.clone();
        self.coordinator
            .submit_input(params)
            .await?
            .permit
            .consume()
            .await?;
        if let Err(error) = self.project_worker(&scope).await {
            self.report_warning(&identity, error).await;
        }
        Ok(())
    }

    async fn begin_admission(&self, identity: AgentTurnRef) -> TalosResult<()> {
        self.ensure_accepting()?;
        let previous = self
            .active
            .lock()
            .expect("active Timeline stream lock")
            .get(&identity.session_id)
            .and_then(|execution| match execution {
                LiveExecution::Running(stream) => {
                    Some((stream.identity.clone(), stream.session.clone()))
                }
                _ => None,
            });
        if let Some((previous, session)) = previous {
            if self
                .coordinator
                .read_session_execution_state(session)
                .await?
                .is_some_and(|state| {
                    state.handoff_ready
                        && state.active_turn.is_none()
                        && state.history_cursor.completed_turn_id.as_deref()
                            == Some(&previous.turn_id)
                })
            {
                self.remove_live_execution(&previous);
            }
        }
        let mut active = self.active.lock().expect("active Timeline stream lock");
        if active.contains_key(&identity.session_id) {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                format!(
                    "session `{}` already has a live Agent execution",
                    identity.session_id
                ),
            ));
        }
        active.insert(
            identity.session_id.clone(),
            LiveExecution::Admitting(identity),
        );
        Ok(())
    }

    pub(crate) fn begin_session_maintenance(
        &self,
        session_id: &str,
    ) -> TalosResult<SessionMaintenanceGuard> {
        let mut active = self.active.lock().expect("active Timeline stream lock");
        if active.contains_key(session_id) {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                format!("session `{session_id}` already has a live Agent execution"),
            ));
        }
        let operation_id = uuid::Uuid::new_v4().simple().to_string();
        active.insert(
            session_id.to_string(),
            LiveExecution::Maintenance {
                operation_id: operation_id.clone(),
            },
        );
        Ok(SessionMaintenanceGuard {
            active: self.active.clone(),
            session_id: session_id.to_string(),
            operation_id,
        })
    }

    fn promote_admission(&self, stream: ActiveTimelineStream) -> TalosResult<()> {
        let mut active = self.active.lock().expect("active Timeline stream lock");
        let Some(current) = active.get(&stream.identity.session_id) else {
            return Err(TalosError::internal(
                "live Agent admission owner is missing",
            ));
        };
        if !current.matches_turn(&stream.identity) {
            return Err(TalosError::internal(
                "live Agent admission owner changed before launch",
            ));
        }
        active.insert(
            stream.identity.session_id.clone(),
            LiveExecution::Running(Box::new(stream)),
        );
        Ok(())
    }

    fn remove_live_execution(&self, identity: &AgentTurnRef) {
        let mut active = self.active.lock().expect("active Timeline stream lock");
        if active
            .get(&identity.session_id)
            .is_some_and(|execution| execution.matches_turn(identity))
        {
            active.remove(&identity.session_id);
        }
    }
}

pub(super) fn command_identity(lease: &CommandLease) -> agent_protocol::AgentCommandIdentity {
    agent_protocol::AgentCommandIdentity {
        command: lease.command,
        idempotency_key: lease.idempotency_key.clone(),
        request_id: lease.request_id.clone(),
    }
}
