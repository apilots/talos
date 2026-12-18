use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent_protocol::{
    AgentAdmissionPermit, AgentContext, AgentInputParams, AgentRunExecution, AgentRunParams,
    AgentRunSettlement,
};
use talos_agent_api::{
    AgentEventPayload, AgentMessage, AgentMessageBlockContent, AgentTurnRef, AgentUserContent,
};
use talos_coordinator::AgentCoordinator;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{AgentExecutionStore, CommandLease};
use tokio::sync::{mpsc, oneshot, watch};

use crate::message_queue::MessageQueueReservation;
use crate::timeline::TimelineEventService;
use crate::SessionMessageQueueService;

mod execution_task;
mod notice;
mod timeline_writer;
mod worker_projection;

#[derive(Clone)]
struct ActiveTimelineStream {
    admitted_through: u64,
    identity: AgentTurnRef,
    session: agent_protocol::AgentSessionContext,
    input_tx: mpsc::Sender<RunningInputCommit>,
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

struct RunningInputCommit {
    permit: AgentAdmissionPermit,
    queued_input: Option<QueuedRunningInput>,
    result_tx: oneshot::Sender<TalosResult<()>>,
}

struct QueuedRunningInput {
    queue: SessionMessageQueueService,
    reservation: Option<MessageQueueReservation>,
    queue_priority: Option<super::service::queue_priority::QueuePriorityOwner>,
}

impl QueuedRunningInput {
    fn commit(mut self) -> TalosResult<()> {
        let reservation = self
            .reservation
            .take()
            .expect("queued running input reservation is consumed once");
        let removed_user = self
            .queue
            .acknowledge_admission(reservation.session_id(), reservation.message_id())?;
        if removed_user {
            if let Some(priority) = &self.queue_priority {
                priority.mark_dirty(reservation.session_id());
            }
        }
        Ok(())
    }
}

impl Drop for QueuedRunningInput {
    fn drop(&mut self) {
        let Some(reservation) = self.reservation.take() else {
            return;
        };
        if let Err(error) = self.queue.release(reservation) {
            tracing::error!(error = %error, "failed to release queued running input reservation");
        }
    }
}

enum ExecutionPurpose {
    Turn,
    Compaction,
}

impl ExecutionPurpose {
    fn is_compaction(&self) -> bool {
        matches!(self, Self::Compaction)
    }
}

/// Product execution projection driver. The Worker commits execution facts
/// before admission returns; this driver materializes them for product policy.
#[derive(Clone)]
pub(crate) struct AgentExecutionDriver {
    // Shared only with the sibling turn policy; assembly owns their identity.
    pub(super) coordinator: Arc<dyn AgentCoordinator>,
    pub(super) execution_store: Arc<dyn AgentExecutionStore>,
    event_service: Arc<TimelineEventService>,
    pub(super) sessions: Arc<crate::session::SessionService>,
    active: Arc<Mutex<HashMap<String, LiveExecution>>>,
    delivery_tasks: tokio_util::task::TaskTracker,
    remote_observation_stop: tokio_util::sync::CancellationToken,
    message_queue: Option<SessionMessageQueueService>,
    queue_priority: Option<super::service::queue_priority::QueuePriorityOwner>,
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
            message_queue: None,
            queue_priority: None,
        }
    }

    pub(crate) fn with_message_queue(mut self, queue: SessionMessageQueueService) -> Self {
        self.message_queue = Some(queue);
        self
    }

    pub(crate) fn with_queue_priority(
        mut self,
        queue_priority: super::service::queue_priority::QueuePriorityOwner,
    ) -> Self {
        self.queue_priority = Some(queue_priority);
        self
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
        prepare: impl std::future::Future<Output = TalosResult<AgentRunParams>>,
        command: Option<CommandLease>,
        automation_origin: Option<talos_types::AutomationTurnOrigin>,
        delivery_input: Option<String>,
        subagent_limit: Option<std::num::NonZeroU32>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        if automation_origin.is_some() && delivery_input.is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Agent execution cannot carry both automation_origin and delivery_input.",
            ));
        }
        self.begin_admission(identity.clone()).await?;
        let mut params = match prepare.await {
            Ok(params) => params,
            Err(error) => {
                self.remove_live_execution(&identity);
                return Err(error);
            }
        };
        params.subagent_limit = subagent_limit;
        params.command = command.as_ref().map(command_identity);
        params.automation_origin = automation_origin.clone();
        params.delivery_input = delivery_input;
        if params.intent != agent_protocol::AgentRunIntent::Start {
            self.remove_live_execution(&identity);
            return Err(TalosError::internal(
                "fresh Agent execution requires a start intent",
            ));
        }
        if let Err(error) = params.validate() {
            self.remove_live_execution(&identity);
            return Err(error);
        }
        let scope = params.context.session.clone();
        let execution = match self.coordinator.start(params).await {
            Ok(execution) => execution,
            Err(error) => {
                self.remove_live_execution(&identity);
                return Err(error);
            }
        };
        self.ingest_admission(identity, execution, scope, ExecutionPurpose::Turn)
            .await
    }

    /// Run one Provider Session maintenance operation through the canonical
    /// Service commit and publication path. The outer result is delivery;
    /// a delivered terminal failure still needs product settlement.
    pub(crate) async fn compact(&self, context: AgentContext) -> TalosResult<TalosResult<()>> {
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
                execution,
                context.session.clone(),
                ExecutionPurpose::Compaction,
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
            AgentRunSettlement::WaitingForInput { .. } => Err(TalosError::internal(
                "Agent compaction cannot wait for input",
            )),
        }
    }

    pub(crate) fn terminal_commit_waiter(
        &self,
        identity: &AgentTurnRef,
    ) -> Option<watch::Receiver<bool>> {
        self.writer_observer(identity).map(|(_, waiter)| waiter)
    }

    /// The Worker can publish WaitingForInput before the previous product writer exits.
    /// Only that writer can release its slot. Never wait for a newer continuation.
    pub(super) async fn wait_for_action_handoff(
        &self,
        identity: &AgentTurnRef,
        waiting_sequence: u64,
    ) {
        let Some((admitted_through, mut waiter)) = self.writer_observer(identity) else {
            return;
        };
        if admitted_through < waiting_sequence {
            // Waiting closes the channel after removal. A terminal commit wakes us
            // for revalidation too. On timeout the normal admission guard still applies.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), waiter.changed()).await;
        }
    }

    fn writer_observer(&self, identity: &AgentTurnRef) -> Option<(u64, watch::Receiver<bool>)> {
        self.active
            .lock()
            .expect("active Timeline stream lock")
            .get(&identity.session_id)
            .and_then(|execution| match execution {
                LiveExecution::Running(active) if active.identity == *identity => Some((
                    active.admitted_through,
                    active.terminal_commit_tx.subscribe(),
                )),
                LiveExecution::Admitting(_)
                | LiveExecution::Running(_)
                | LiveExecution::Maintenance { .. } => None,
            })
    }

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

    /// Persist and schedule delivery of one direct running input.
    pub(crate) async fn admit_running_input(
        &self,
        params: AgentInputParams,
        command: Option<CommandLease>,
    ) -> TalosResult<()> {
        self.admit_running_input_inner(params, command, None).await
    }

    /// Persist one queued running input, consume its queue reservation, and schedule delivery.
    pub(crate) async fn admit_queued_running_input(
        &self,
        params: AgentInputParams,
        command: Option<CommandLease>,
        message_queue: SessionMessageQueueService,
        reservation: MessageQueueReservation,
        mark_queue_priority_dirty: bool,
    ) -> TalosResult<()> {
        self.admit_running_input_inner(
            params,
            command,
            Some(QueuedRunningInput {
                queue: message_queue,
                reservation: Some(reservation),
                queue_priority: mark_queue_priority_dirty
                    .then(|| self.queue_priority.clone())
                    .flatten(),
            }),
        )
        .await
    }

    async fn admit_running_input_inner(
        &self,
        params: AgentInputParams,
        command: Option<CommandLease>,
        queued_input: Option<QueuedRunningInput>,
    ) -> TalosResult<()> {
        self.ensure_accepting()?;
        let identity = params.identity.clone();
        let active = self
            .active
            .lock()
            .expect("active Timeline stream lock")
            .get(&identity.session_id)
            .and_then(|execution| match execution {
                LiveExecution::Running(active) if active.identity == identity => {
                    Some((**active).clone())
                }
                LiveExecution::Admitting(_)
                | LiveExecution::Running(_)
                | LiveExecution::Maintenance { .. } => None,
            })
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "message input targets no active Timeline writer",
                )
            })?;
        let mut params = params;
        params.command = command.as_ref().map(command_identity);
        let admission = self.coordinator.submit_input(params).await?;
        let (result_tx, result_rx) = oneshot::channel();
        active
            .input_tx
            .send(RunningInputCommit {
                permit: admission.permit,
                queued_input,
                result_tx,
            })
            .await
            .map_err(|_| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "Agent Turn ended before input admission could be committed",
                )
            })?;
        result_rx.await.map_err(|_| {
            TalosError::new(
                ErrorCode::Conflict,
                "Agent Turn ended while input admission was being committed",
            )
        })??;
        Ok(())
    }

    pub(crate) async fn resume_waiting_input(
        &self,
        context: AgentContext,
        input: AgentMessage,
        command: Option<CommandLease>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        let identity = context.identity();
        user_action_response(&input).ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "waiting Agent continuation requires one UserAction response",
            )
        })?;
        self.begin_admission(identity.clone()).await?;
        let execution = match self
            .coordinator
            .start(AgentRunParams {
                subagent_limit: None,
                command: command.as_ref().map(command_identity),
                automation_origin: None,
                delivery_input: None,
                context: context.clone(),
                input,
                intent: agent_protocol::AgentRunIntent::RespondUserAction,
            })
            .await
        {
            Ok(execution) => execution,
            Err(error) => {
                self.remove_live_execution(&identity);
                return Err(error);
            }
        };
        self.ingest_admission(identity, execution, context.session, ExecutionPurpose::Turn)
            .await
    }

    async fn begin_admission(&self, identity: AgentTurnRef) -> TalosResult<()> {
        self.ensure_accepting()?;
        let previous = self
            .active
            .lock()
            .expect("active Timeline stream lock")
            .get(&identity.session_id)
            .and_then(|execution| match execution {
                LiveExecution::Running(stream) => Some(stream.identity.clone()),
                _ => None,
            });
        if let Some(previous) = previous {
            if self
                .execution_store
                .get_latest_agent_terminal_event(&identity.session_id)
                .await?
                .is_some_and(|record| record.event.identity == previous)
            {
                // A projected Worker terminal proves execution exited even while product
                // title/usage side effects are still completing on the previous writer.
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

fn user_action_response(input: &AgentMessage) -> Option<(&str, &talos_types::UserActionResponse)> {
    if input.blocks.len() != 1 {
        return None;
    }
    let AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
        action_id,
        response,
    }) = &input.blocks[0].content
    else {
        return None;
    };
    Some((action_id, response))
}

fn command_identity(lease: &CommandLease) -> agent_protocol::AgentCommandIdentity {
    agent_protocol::AgentCommandIdentity {
        command: lease.command,
        idempotency_key: lease.idempotency_key.clone(),
        request_id: lease.request_id.clone(),
    }
}

#[cfg(test)]
#[path = "agent_execution/handoff_tests.rs"]
mod handoff_tests;
