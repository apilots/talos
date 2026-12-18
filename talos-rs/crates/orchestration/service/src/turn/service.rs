use std::sync::Arc;

use agent_protocol::{AgentInputParams, AgentRunParams, AgentRunSettlement, NodeAdmissionGates};
use talos_agent_api::{
    ActiveTurnState, AgentEventPayload as CanonicalAgentEventPayload, AgentRunMetrics,
    AgentStopReason, AgentTurnRef, AgentUserContent, AgentUserInput,
};
use talos_error::{TalosError, TalosResult};
use talos_store::profile::{
    ModelCallUsageUpdate, ProfileStore, ProfileUsageUpdate, TurnUsageUpdate,
};
use talos_store::session::{CommandLease, SessionRecord};
use talos_types::{
    ModelUsageKind, SessionInfo, StartTurnRequest, StartTurnResponse, TalosConfig,
    TurnCommandStatus, UserActionResponse, UserActionState,
};
use tokio::sync::oneshot;
use {tracing::error, uuid::Uuid};

use crate::message_queue::MessageQueueReservation;
use crate::SessionMessageQueueService;

use super::{
    auto_dispatch_session_from_event, retry_idempotency_key, turn_submission_hash,
    validate_active_turn_input, validate_retry_request, validate_user_input, AgentExecutionDriver,
    PreparedTurnSubmission, StartTurnReservation, TurnRetryParams,
};

#[path = "../automation/goal_loop/turn.rs"]
mod automation_runtime;
mod completion;
mod destruction;
mod input;
mod interrupt;
mod managed_wake;
mod message_queue;
pub(crate) mod queue_priority;
mod rebuild;
mod retry;
mod submission;

#[path = "service_subagent.rs"]
mod subagent;
#[path = "user_action_resume.rs"]
mod user_action_resume;

#[path = "service/git_placement.rs"]
mod git_placement;
pub(crate) use git_placement::WorkerPlacementAccepted;
pub(super) use submission::TurnSubmission;
use submission::{PreparedExecutionSubmission, SubmissionPreparation, TURN_SUBMISSION_LEASE_MS};

#[derive(Clone)]
pub(crate) struct TurnService {
    pub(super) execution: AgentExecutionDriver,
    automation:
        Arc<std::sync::OnceLock<Arc<crate::automation::goal_loop::SessionAutomationService>>>,
    profile_store: Arc<dyn ProfileStore>,
    message_queue: SessionMessageQueueService,
    base_config: TalosConfig,
    execution_gate: Arc<NodeAdmissionGates>,
    nodes: Option<crate::ProductNodeAccess>,
    wake_dispatches:
        Arc<std::sync::Mutex<std::collections::HashSet<(String, managed_wake::WakeCandidate)>>>,
    session_owner: Arc<std::sync::RwLock<Option<talos_run_control::SessionOwner>>>,
    scan_policy: Arc<std::sync::RwLock<SessionScanPolicy>>,
    queue_priority: queue_priority::QueuePriorityOwner,
}

struct SessionScanPolicy {
    scope: agent_protocol::SessionScanScope,
    selected_session: Option<String>,
}

impl Default for SessionScanPolicy {
    fn default() -> Self {
        Self {
            scope: agent_protocol::SessionScanScope::All,
            selected_session: None,
        }
    }
}

impl TurnService {
    pub(crate) fn track_admission(
        &self,
    ) -> TalosResult<tokio_util::task::task_tracker::TaskTrackerToken> {
        self.execution.track_admission()
    }

    pub(crate) fn begin_execution_drain(&self) {
        self.execution.begin_delivery_drain();
    }

    pub(crate) async fn drain_execution_delivery(&self) {
        self.execution.drain_delivery().await;
        self.release_session_queue_owner_best_effort().await;
    }

    /// Assemble turn policy around the existing execution driver and its shared dependencies.
    pub fn new(
        execution: AgentExecutionDriver,
        profile_store: Arc<dyn ProfileStore>,
        message_queue: SessionMessageQueueService,
        base_config: TalosConfig,
        execution_gate: Arc<NodeAdmissionGates>,
    ) -> Self {
        let queue_priority = queue_priority::QueuePriorityOwner::default();
        Self {
            execution: execution
                .with_message_queue(message_queue.clone())
                .with_queue_priority(queue_priority.clone()),
            automation: Default::default(),
            profile_store,
            message_queue,
            base_config,
            execution_gate,
            nodes: None,
            wake_dispatches: Default::default(),
            session_owner: Default::default(),
            scan_policy: Default::default(),
            queue_priority,
        }
    }

    pub(crate) fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        *self.session_owner.write().expect("session owner lock") = Some(owner);
    }

    pub(crate) fn session_owner(&self) -> Option<talos_run_control::SessionOwner> {
        self.session_owner
            .read()
            .expect("session owner lock")
            .clone()
    }

    pub(crate) fn pin_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<talos_run_control::SessionLease>> {
        self.session_owner()
            .map(|owner| owner.pin(session_id))
            .transpose()
    }

    pub(crate) fn set_session_scan_scope(&self, scope: agent_protocol::SessionScanScope) {
        self.scan_policy
            .write()
            .expect("Session scan policy lock")
            .scope = scope;
        if let Some(port) = self.queue_priority.embedded_port() {
            port.set_delivery_scan_scope(scope);
        }
    }

    pub(crate) fn background_scan_enabled(&self) -> bool {
        self.scan_policy
            .read()
            .expect("Session scan policy lock")
            .scope
            != agent_protocol::SessionScanScope::Disabled
    }

    pub(crate) fn select_session_for_scan(&self, session_id: &str) {
        let selected = {
            let mut policy = self.scan_policy.write().expect("Session scan policy lock");
            if policy.scope == agent_protocol::SessionScanScope::Selected {
                policy.selected_session = Some(session_id.to_owned());
                true
            } else {
                false
            }
        };
        if selected {
            if let Some(port) = self.queue_priority.embedded_port() {
                port.select_delivery_scan_session(session_id);
            }
        }
    }

    pub(crate) fn includes_session_in_scan(&self, session_id: &str) -> bool {
        let policy = self.scan_policy.read().expect("Session scan policy lock");
        match policy.scope {
            agent_protocol::SessionScanScope::Disabled => false,
            agent_protocol::SessionScanScope::Selected => {
                policy.selected_session.as_deref() == Some(session_id)
            }
            agent_protocol::SessionScanScope::All => true,
        }
    }

    pub(crate) fn with_managed_workers(mut self, nodes: crate::ProductNodeAccess) -> Self {
        self.nodes = Some(nodes);
        self
    }

    pub(crate) async fn compact_session(
        &self,
        session: SessionRecord,
        ownership: Option<talos_run_control::SessionLease>,
        identity: AgentTurnRef,
    ) -> TalosResult<SessionInfo> {
        let service = self.clone();
        await_admission(self.execution.track_admission()?, async move {
            let _ownership = ownership;
            service.compact_session_owned(session, identity).await
        })
        .await
    }

    async fn compact_session_owned(
        &self,
        session: SessionRecord,
        identity: AgentTurnRef,
    ) -> TalosResult<SessionInfo> {
        let _admission_guard = self
            .execution_gate
            .for_node(&session.execution_node_id)
            .read_owned()
            .await;
        let context = self
            .execution
            .sessions
            .build_agent_context(&session, identity)
            .await?;
        let session_id = session.id.clone();
        let outcome = self.execution.compact(context).await?;
        let settlement = self.recover_worker_settlements(&session_id, false).await;
        if let Err(error) = outcome {
            if let Err(settlement_error) = settlement {
                talos_logging::report_error(&settlement_error);
            }
            return Err(error);
        }
        settlement?;
        let record = self
            .execution
            .sessions
            .load_record(&session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::SessionNotFound,
                    "Session is unavailable.",
                )
            })?;
        self.execution.sessions.session_info(&record).await
    }

    pub fn validate_start_turn_request(request: &StartTurnRequest) -> TalosResult<()> {
        validate_user_input(&request.input)
    }

    pub async fn submit_start_turn(
        &self,
        session: SessionRecord,
        request: StartTurnRequest,
        prepared: PreparedTurnSubmission,
    ) -> TalosResult<StartTurnResponse> {
        Self::validate_start_turn_request(&request)?;
        self.submit_turn(
            session,
            TurnSubmission {
                origin: None,
                delivery_input: None,
                queue_message_id: None,
                input: request.input,
                retry_of_message_id: None,
                git_placement: request.git_placement,
            },
            None,
            Some(prepared),
            None,
        )
        .await
    }

    pub(super) async fn submit_turn(
        &self,
        session: SessionRecord,
        submission: TurnSubmission,
        idempotency_key: Option<String>,
        prepared: Option<PreparedTurnSubmission>,
        auto_dispatch_ready: Option<oneshot::Receiver<()>>,
    ) -> TalosResult<StartTurnResponse> {
        let service = self.clone();
        await_admission(self.execution.track_admission()?, async move {
            service
                .submit_turn_owned(
                    session,
                    submission,
                    idempotency_key,
                    prepared,
                    auto_dispatch_ready,
                )
                .await
        })
        .await
    }

    async fn submit_turn_owned(
        &self,
        session: SessionRecord,
        submission: TurnSubmission,
        idempotency_key: Option<String>,
        prepared: Option<PreparedTurnSubmission>,
        auto_dispatch_ready: Option<oneshot::Receiver<()>>,
    ) -> TalosResult<StartTurnResponse> {
        let prepared = match self
            .prepare_turn_submission(&session, submission, idempotency_key, prepared)
            .await?
        {
            SubmissionPreparation::Ready(prepared) => prepared,
            SubmissionPreparation::Completed(response) => return Ok(response),
        };
        let PreparedExecutionSubmission {
            ownership,
            _delivery_gate_guard,
            _automation_guard,
            _admission_guard,
            request_id,
            turn_id,
            message_id,
            mut command_lease,
            input,
            origin,
            delivery_input,
            git_placement,
        } = *prepared;

        let session_id = session.id.clone();
        let identity = AgentTurnRef::new(&session_id, &turn_id);
        let submitted_at = command_lease.as_ref().map_or_else(
            || chrono::Utc::now().timestamp(),
            |command| command.created_at / 1_000,
        );

        let mut placement_completed = false;
        let prepared_delivery_input = delivery_input.clone();
        let prepare = async {
            let sessions = &self.execution.sessions;
            let session = sessions.load_record(&session_id).await?.ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "The Session no longer exists.",
                )
            })?;
            let input =
                super::completed_agent_user_input(&turn_id, &message_id, input, submitted_at)?;
            let context = if let Some(placement) = git_placement {
                let context = self
                    .prepare_placement(&session, identity.clone(), placement)
                    .await?;
                placement_completed = true;
                context
            } else {
                sessions
                    .build_agent_context(&session, identity.clone())
                    .await?
            };
            Ok(AgentRunParams {
                subagent_limit: None,
                command: None,
                automation_origin: None,
                delivery_input: prepared_delivery_input.clone(),
                context,
                input,
                intent: agent_protocol::AgentRunIntent::Start,
            })
        };
        let automation_object = origin
            .as_ref()
            .map(crate::automation::goal_loop::automation_object);
        let subagent_limit = matches!(
            session.tree_identity,
            talos_store::session::SessionTreeIdentity::Subagent { .. }
        )
        .then_some(self.base_config.agent.subagent_admission.max_active_turns);
        let execution_result = self
            .execution
            .start(
                identity.clone(),
                prepare,
                command_lease.clone(),
                origin,
                delivery_input,
                subagent_limit,
            )
            .await
            .map_err(|error| {
                if placement_completed {
                    WorkerPlacementAccepted::mark(error)
                } else {
                    error
                }
            });
        let completion = match execution_result {
            Ok(completion) => completion,
            Err(error) => {
                if crate::turn::WorkerPlacementAccepted::contains(&error) {
                    if let Some(command) = command_lease.take() {
                        if let Err(release_error) = self
                            .execution
                            .execution_store
                            .release_command(command, talos_store::session::CommandRelease::Retain)
                            .await
                        {
                            talos_logging::report_error(&release_error);
                        }
                    }
                } else if !agent_protocol::AgentAdmissionUnconfirmed::contains(&error) {
                    self.release_command(command_lease.take()).await;
                }
                return Err(error);
            }
        };
        if let Some(automation) = self.automation.get() {
            if let Some(object) = automation_object {
                automation.forget_explicit_dispatch(&session_id, &object);
            }
            automation.emit(&session_id);
        }
        self.spawn_turn_completion(
            identity,
            &session.execution_node_id,
            auto_dispatch_ready,
            completion,
            ownership,
        );

        Ok(StartTurnResponse {
            request_id,
            message_id: Some(message_id),
            session_id,
            turn_id,
            status: TurnCommandStatus::Accepted,
        })
    }

    pub(crate) async fn recover_if_orphan(&self, session: &SessionRecord) -> TalosResult<()> {
        if let Some(active) = self.canonical_active_turn(&session.id).await? {
            if !self.is_turn_execution_active(&active.identity) {
                user_action_resume::recover_erased(self.clone(), session.clone(), active).await?;
            }
        }
        Ok(())
    }

    /// The caller holds the product Session lease. Only consult the Worker when a
    /// projected turn, not a live local execution, would otherwise block the command.
    pub(crate) async fn preflight_projected_turn(
        &self,
        session: &SessionRecord,
    ) -> TalosResult<()> {
        if self.session_owner().is_some()
            && self
                .canonical_active_turn(&session.id)
                .await?
                .is_some_and(|active| !self.is_turn_execution_active(&active.identity))
        {
            self.execution
                .sessions
                .ensure_execution_product_binding(session)
                .await?;
            self.observe_active_turn(session).await?;
        }
        Ok(())
    }

    pub(crate) fn is_turn_execution_active(&self, identity: &AgentTurnRef) -> bool {
        self.execution.has_active_turn(identity)
    }

    pub(crate) async fn run_when_session_idle<T, F, Fut>(
        &self,
        session_id: &str,
        operation: F,
    ) -> TalosResult<Option<T>>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = TalosResult<T>>,
    {
        let _maintenance = match self.execution.begin_session_maintenance(session_id) {
            Ok(maintenance) => maintenance,
            Err(error) if error.is_code(talos_error::ErrorCode::ActiveTurnRunning) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if self.canonical_active_turn(session_id).await?.is_some() {
            return Ok(None);
        }
        operation().await.map(Some)
    }
}

/// Keep Service admission and its completion handoff alive if the request is dropped.
/// This task owns only product submission; Harness continues to own execution cleanup.
pub(crate) async fn await_admission<T: Send + 'static>(
    admission_guard: tokio_util::task::task_tracker::TaskTrackerToken,
    admission: impl std::future::Future<Output = TalosResult<T>> + Send + 'static,
) -> TalosResult<T> {
    tokio::spawn(async move {
        let _admission = admission_guard;
        let result = admission.await;
        if let Err(error) = &result {
            error!(error = %error, "Agent admission failed");
        }
        result
    })
    .await
    .map_err(|error| {
        TalosError::internal_with_source(
            "Agent admission task stopped; technical details were withheld.",
            error,
        )
    })?
}

#[path = "service/title.rs"]
mod title;
