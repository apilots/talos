use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::coordinator::AgentCoordinator;
use crate::turn::session_gate::{self, IngressReservation, RunAdmission, SessionGate};
use agent_protocol::{
    AgentContext, AgentInputParams, AgentRunExecution, AgentRunParams, AgentRunSettlement,
};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};

use tokio::sync::{oneshot, watch};

use crate::timeline::TimelineEventService;

mod delivery;
mod execution_task;
mod notice;
mod timeline_writer;

#[derive(Clone)]
struct ActiveTimelineStream {
    execution_id: u64,
    admitted_through: u64,
    identity: AgentTurnRef,
    session: agent_protocol::AgentSessionContext,
    terminal_commit_tx: watch::Sender<bool>,
    mock_ingress: Arc<Mutex<Option<IngressReservation>>>,
}

pub(super) fn next_execution_id() -> u64 {
    static NEXT_EXECUTION_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_EXECUTION_ID.fetch_add(1, Ordering::Relaxed)
}

/// Execution event delivery driver. `SessionGate` alone grants or rejects local
/// Session admission & maintenance reservations; this driver manages live
/// timeline delivery streams (fenced by `execution_id`) and usage settlement.
#[derive(Clone)]
pub(crate) struct AgentExecutionDriver {
    // Shared only with the sibling turn policy; assembly owns their identity.
    pub(super) coordinator: Arc<dyn AgentCoordinator>,
    session_gate: SessionGate,
    pub(super) event_service: Arc<TimelineEventService>,
    pub(super) sessions: Arc<crate::session::SessionService>,
    delivery_streams: Arc<Mutex<HashMap<String, ActiveTimelineStream>>>,
    delivery_tasks: tokio_util::task::TaskTracker,
    remote_observation_stop: tokio_util::sync::CancellationToken,
    pub(super) child_observer: Arc<std::sync::OnceLock<std::sync::Weak<super::TurnService>>>,
}

impl AgentExecutionDriver {
    pub(crate) fn session_gate(&self) -> &SessionGate {
        &self.session_gate
    }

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

    pub(crate) fn spawn_delivery(
        &self,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.delivery_tasks.spawn(future);
    }

    pub(crate) fn has_delivery_stream(&self, session_id: &str) -> bool {
        self.delivery_streams
            .lock()
            .expect("active Timeline stream lock")
            .contains_key(session_id)
    }

    pub(crate) fn new(
        coordinator: Arc<dyn AgentCoordinator>,
        event_service: Arc<TimelineEventService>,
        sessions: Arc<crate::session::SessionService>,
    ) -> Self {
        let session_gate = coordinator
            .session_gate()
            .unwrap_or_else(SessionGate::ephemeral);
        Self {
            coordinator,
            session_gate,
            event_service,
            sessions,
            delivery_streams: Arc::new(Mutex::new(HashMap::new())),
            delivery_tasks: tokio_util::task::TaskTracker::new(),
            remote_observation_stop: tokio_util::sync::CancellationToken::new(),
            child_observer: Default::default(),
        }
    }

    pub(crate) async fn start(
        &self,
        identity: AgentTurnRef,
        prepare: impl std::future::Future<Output = TalosResult<AgentRunParams>>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.start_with_admission(identity, RunAdmission::NewTurn, prepare)
            .await
    }

    pub(crate) async fn start_with_admission(
        &self,
        identity: AgentTurnRef,
        admission: RunAdmission,
        prepare: impl std::future::Future<Output = TalosResult<AgentRunParams>>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.ensure_accepting()?;
        let ingress = self
            .session_gate
            .reserve_turn_ingress(&identity, admission)?;
        let token = ingress.token();
        session_gate::with_turn_token(token, async move {
            let params = prepare.await?;
            let scope = params.context.session.clone();
            let execution = self.coordinator.start(params).await?;
            self.ingest_admission(identity, execution, scope, ingress)
                .await
        })
        .await
    }

    /// Run one Provider Session maintenance operation through the canonical
    /// Service commit and publication path. The outer result is delivery;
    /// a delivered terminal failure still needs product settlement.
    pub(crate) async fn compact(
        &self,
        identity: AgentTurnRef,
        prepare: impl std::future::Future<Output = TalosResult<AgentContext>>,
    ) -> TalosResult<TalosResult<()>> {
        self.ensure_accepting()?;
        let ingress = self
            .session_gate
            .reserve_turn_ingress(&identity, RunAdmission::NewTurn)?;
        let token = ingress.token();
        let completion = session_gate::with_turn_token(token, async move {
            let context = prepare.await?;
            let execution = self.coordinator.compact_session(context.clone()).await?;
            let [_started] = execution.admission.events.as_slice() else {
                return Err(TalosError::internal(
                    "Agent compaction admission must contain one TurnStarted event",
                ));
            };
            self.ingest_admission(identity, execution, context.session, ingress)
                .await
        })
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
        self.delivery_streams
            .lock()
            .expect("active Timeline stream lock")
            .get(&identity.session_id)
            .filter(|active| active.identity == *identity)
            .map(|active| active.terminal_commit_tx.subscribe())
    }

    #[cfg(test)]
    pub(crate) fn has_active_turn(&self, identity: &AgentTurnRef) -> bool {
        self.session_gate.is_turn_active(identity)
            || self
                .delivery_streams
                .lock()
                .expect("active Timeline stream lock")
                .get(&identity.session_id)
                .is_some_and(|active| active.identity == *identity)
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

    /// Execution checks the exact running Turn for both autonomous and client starts.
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
        if let Err(error) = self.deliver_events(&scope).await {
            self.report_warning(&identity, error).await;
        }
        Ok(())
    }

    /// Wait until an in-flight Turn admission hands off to durable execution or aborts.
    pub(super) async fn wait_for_admission(&self, session: &str) {
        self.session_gate.wait_for_admission(session).await;
    }

    fn register_stream(&self, stream: ActiveTimelineStream) {
        let mut streams = self
            .delivery_streams
            .lock()
            .expect("active Timeline stream lock");
        streams.insert(stream.identity.session_id.clone(), stream);
    }

    fn remove_stream(&self, stream: &ActiveTimelineStream) {
        let mut streams = self
            .delivery_streams
            .lock()
            .expect("active Timeline stream lock");
        if streams
            .get(&stream.identity.session_id)
            .is_some_and(|current| current.execution_id == stream.execution_id)
        {
            streams.remove(&stream.identity.session_id);
        }
    }
}
