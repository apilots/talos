use std::{sync::Arc, time::Duration};

use agent_protocol::{AgentRunIntent, AgentRunParams, AgentRunSettlement, NodeAdmissionGates};
use talos_agent_api::{
    AgentEventPayload as CanonicalAgentEventPayload, AgentStopReason, AgentTurnRef, AgentUserInput,
};
use talos_error::{TalosError, TalosResult};
use talos_store::profile::{
    ModelCallUsageUpdate, ProfileStore, ProfileUsageUpdate, TurnUsageUpdate,
};
use talos_store::session::{
    CommandLease, CommandReservation, IdempotencyReservation, IdempotentCommand, SessionRecord,
};
use talos_types::{
    ModelUsageKind, SessionInfo, StartTurnRequest, StartTurnResponse, TalosConfig,
    TurnCommandStatus, UserActionResponse, UserActionState,
};
use tokio::sync::oneshot;
use {tracing::error, uuid::Uuid};

pub(crate) use message_queue::QueueRoute;

use super::{
    retry_idempotency_key, start_response_from_idempotency_record, start_turn_hash,
    turn_submission_hash, validate_retry_request, validate_user_input, AgentExecutionDriver,
    PreparedTurnSubmission, StartTurnReservation, TurnRetryParams,
};

mod automation_route;
use automation_route::AutomationRoute;
mod completion;
mod destruction;
mod input;
mod interrupt;
mod message_queue;

#[path = "user_action_resume.rs"]
mod user_action_resume;

#[path = "service/git_placement.rs"]
mod git_placement;
pub(crate) use git_placement::WorkerPlacementAccepted;

const TURN_SUBMISSION_LEASE_MS: i64 = 30_000;

#[derive(Clone)]
pub(crate) struct TurnService {
    pub(super) execution: AgentExecutionDriver,
    pub(crate) automation: Arc<std::sync::OnceLock<AutomationRoute>>,
    profile_store: Arc<dyn ProfileStore>,
    pub(crate) message_queue: QueueRoute,
    base_config: TalosConfig,
    execution_gate: Arc<NodeAdmissionGates>,
    nodes: Option<crate::ProductNodeAccess>,
    session_owner: Arc<std::sync::RwLock<Option<talos_run_control::SessionOwner>>>,
    scan_policy: Arc<std::sync::RwLock<SessionScanPolicy>>,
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

struct TurnSubmission {
    input: AgentUserInput,
    intent: AgentRunIntent,
    git_placement: Option<talos_types::GitPlacement>,
}

impl TurnService {
    pub(crate) async fn project_fork_history(
        &self,
        child: &SessionRecord,
        cutoff: i64,
    ) -> TalosResult<()> {
        let context = self
            .execution
            .sessions
            .build_agent_session_context(child)
            .await?;
        self.execution.deliver_through(&context, Some(cutoff)).await
    }

    /// The journal reader may discover Worker-started children. Keep the link
    /// weak so background delivery cannot retain a stopped product runtime.
    pub(crate) fn shared(self) -> Arc<Self> {
        let service = Arc::new(self);
        assert!(service
            .execution
            .child_observer
            .set(Arc::downgrade(&service))
            .is_ok());
        service
    }

    pub(crate) fn begin_execution_drain(&self) {
        self.execution.begin_delivery_drain();
    }

    pub(crate) async fn drain_execution_delivery(&self) {
        self.execution.drain_delivery().await;
    }

    /// Assemble turn policy around the existing execution driver and its shared dependencies.
    pub fn new(
        execution: AgentExecutionDriver,
        profile_store: Arc<dyn ProfileStore>,

        base_config: TalosConfig,
        execution_gate: Arc<NodeAdmissionGates>,
    ) -> Self {
        Self {
            message_queue: QueueRoute::new(),
            execution,
            automation: Default::default(),
            profile_store,

            base_config,
            execution_gate,
            nodes: None,
            session_owner: Default::default(),
            scan_policy: Default::default(),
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
    }

    pub(crate) fn background_scan_enabled(&self) -> bool {
        self.scan_policy
            .read()
            .expect("Session scan policy lock")
            .scope
            != agent_protocol::SessionScanScope::Disabled
    }

    pub(crate) fn select_session_for_scan(&self, session_id: &str) {
        let mut policy = self.scan_policy.write().expect("Session scan policy lock");
        if policy.scope == agent_protocol::SessionScanScope::Selected {
            policy.selected_session = Some(session_id.to_owned());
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
        let context = self
            .execution
            .sessions
            .build_agent_context(&session, identity)
            .await?;
        let session_id = session.id.clone();
        let outcome = self
            .execution
            .compact(&session.execution_node_id, context)
            .await?;
        let settlement = self.recover_worker_settlements(&session_id).await;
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

    pub(crate) async fn reserve_start_turn(
        &self,
        request: &StartTurnRequest,
        idempotency_key: Option<&str>,
        wake_wait: Duration,
    ) -> TalosResult<StartTurnReservation> {
        let command = idempotency_key
            .map(|key| start_turn_hash(request).map(|hash| (key, hash)))
            .transpose()?;
        self.reserve_turn_submission(&request.session_id, command, wake_wait)
            .await
    }

    async fn reserve_turn_submission(
        &self,
        session_id: &str,
        command: Option<(&str, String)>,
        wake_wait: Duration,
    ) -> TalosResult<StartTurnReservation> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let prepared = PreparedTurnSubmission {
            request_id: format!("req_{}", Uuid::new_v4().simple()),
            turn_id: format!("turn_{}", Uuid::new_v4().simple()),
            message_id: format!("msg_{}", Uuid::new_v4().simple()),
            command: None,
        };
        let Some((key, request_hash)) = command else {
            return Ok(StartTurnReservation::Ready(prepared));
        };
        if key.trim().is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Idempotency-Key must not be empty",
            ));
        }
        let reservation = self
            .execution
            .reserve_command(CommandReservation {
                session_id: session_id.to_owned(),
                command: IdempotentCommand::TurnSubmission,
                idempotency_key: key.to_string(),
                request_hash,
                request_id: prepared.request_id,
                turn_id: prepared.turn_id,
                message_id: prepared.message_id,
                lease_id: format!("lease_{}", Uuid::new_v4().simple()),
                now: now_ms,
                lease_expires_at: now_ms
                    .saturating_add(TURN_SUBMISSION_LEASE_MS + wake_wait.as_millis() as i64),
                record_expires_at: Some(now_ms.saturating_add(
                    (self.base_config.agent.command_idempotency_ttl_hours as i64) * 60 * 60 * 1000,
                )),
            })
            .await?;
        match reservation {
            IdempotencyReservation::Reserved(command) => {
                Ok(StartTurnReservation::Ready(PreparedTurnSubmission {
                    request_id: command.request_id.clone(),
                    turn_id: command.turn_id.clone(),
                    message_id: command.message_id.clone(),
                    command: Some(command),
                }))
            }
            IdempotencyReservation::Completed(record) => Ok(StartTurnReservation::Completed(
                start_response_from_idempotency_record(record)?,
            )),
            IdempotencyReservation::InProgress => Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "The idempotent Turn submission is still in progress",
            )),
        }
    }

    pub(crate) async fn release_start_turn(&self, prepared: PreparedTurnSubmission) {
        self.release_command(prepared.command).await;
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
                input: request.input,
                intent: AgentRunIntent::Start,
                git_placement: request.git_placement,
            },
            prepared,
        )
        .await
    }

    async fn submit_turn(
        &self,
        session: SessionRecord,
        submission: TurnSubmission,
        prepared: PreparedTurnSubmission,
    ) -> TalosResult<StartTurnResponse> {
        let service = self.clone();
        await_admission(self.execution.track_admission()?, async move {
            service
                .submit_turn_owned(session, submission, prepared)
                .await
        })
        .await
    }

    async fn submit_turn_owned(
        &self,
        session: SessionRecord,
        submission: TurnSubmission,
        prepared: PreparedTurnSubmission,
    ) -> TalosResult<StartTurnResponse> {
        let ownership = match self.pin_session(&session.id) {
            Ok(ownership) => ownership,
            Err(error) => {
                self.release_start_turn(prepared).await;
                return Err(error);
            }
        };
        let _admission_guard = self
            .execution_gate
            .for_node(&session.execution_node_id)
            .read_owned()
            .await;
        let session_id = session.id.clone();
        let PreparedTurnSubmission {
            request_id,
            turn_id,
            message_id,
            command: mut command_lease,
        } = prepared;
        let identity = AgentTurnRef::new(&session_id, &turn_id);
        let submitted_at = command_lease.as_ref().map_or_else(
            || chrono::Utc::now().timestamp(),
            |command| command.created_at / 1_000,
        );

        let mut placement_completed = false;
        let prepare = async {
            let sessions = &self.execution.sessions;
            let session = sessions.load_record(&session_id).await?.ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "The Session no longer exists.",
                )
            })?;
            let git_placement = submission.git_placement;
            let input = super::completed_agent_user_input(
                &turn_id,
                &message_id,
                submission.input,
                submitted_at,
            )?;
            let context = if let Some(placement) = git_placement {
                let context = self
                    .prepare_placement(&session, identity.clone(), placement, &input)
                    .await?;
                placement_completed = true;
                context
            } else {
                sessions
                    .build_agent_context(&session, identity.clone())
                    .await?
            };
            Ok(AgentRunParams {
                session_input: None,
                subagent_limit: None,
                command: None,
                automation_origin: None,
                context,
                input,
                intent: submission.intent,
            })
        };
        let execution_result = self
            .execution
            .start(
                identity.clone(),
                &session.execution_node_id,
                prepare,
                command_lease.clone(),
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
        self.spawn_turn_completion(identity, &session.execution_node_id, completion, ownership);

        Ok(StartTurnResponse {
            request_id,
            message_id: Some(message_id.clone()),
            session_id,
            turn_id,
            status: TurnCommandStatus::Accepted,
        })
    }

    pub(crate) async fn submit_retry(
        &self,
        actor: &crate::Actor,
        session: SessionRecord,
        request: TurnRetryParams,
    ) -> TalosResult<StartTurnResponse> {
        validate_retry_request(&request)?;
        validate_user_input(&request.input)?;
        let idempotency_key = retry_idempotency_key(&request);
        let wake_wait = match &self.nodes {
            Some(nodes) => {
                nodes
                    .managed_request_wait(&session.execution_node_id)
                    .await?
            }
            None => Duration::ZERO,
        };
        let hash = turn_submission_hash(&session.id, &request.input)?;
        let prepared = match self
            .reserve_turn_submission(&session.id, Some((&idempotency_key, hash)), wake_wait)
            .await?
        {
            StartTurnReservation::Ready(prepared) => prepared,
            StartTurnReservation::Completed(response) => return Ok(response),
        };
        let admission = async {
            let sessions = &self.execution.sessions;
            sessions.ensure_execution_supported(&session.id).await?;
            sessions.ensure_session_source(&session).await?;
            #[cfg(feature = "control-plane")]
            if let Some(nodes) = self.nodes.as_ref().filter(|_| !wake_wait.is_zero()) {
                // A later delivery invalidates the grant without storing retry state.
                let checkpoint = self
                    .execution
                    .execution_store
                    .delivery_cursor(&session.id)
                    .await?
                    .map(|cursor| (cursor.generation, cursor.offset));
                return nodes
                    .server()?
                    .acquire_retry_worker(
                        actor,
                        &session.execution_node_id,
                        &session.id,
                        checkpoint,
                        &request.retry_of_message_id,
                        request.retry_wake_token.as_deref(),
                    )
                    .await;
            }
            let _ = (actor, &request.retry_wake_token);
            Ok::<Option<tokio::sync::OwnedRwLockReadGuard<()>>, TalosError>(None)
        }
        .await;
        // submit_turn takes the same node gate in its detached admission task.
        if let Err(error) = admission {
            self.release_start_turn(prepared).await;
            return Err(error);
        }
        drop(admission);
        self.submit_turn(
            session,
            TurnSubmission {
                input: request.input,
                intent: AgentRunIntent::Retry {
                    retry_of_message_id: request.retry_of_message_id,
                },
                git_placement: None,
            },
            prepared,
        )
        .await
    }

    #[cfg(test)]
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
        operation().await.map(Some)
    }

    async fn release_command(&self, command: Option<CommandLease>) {
        let Some(command) = command else {
            return;
        };
        if let Err(error) = self
            .execution
            .execution_store
            .release_command(command, talos_store::session::CommandRelease::Discard)
            .await
        {
            error!(error = %error, "failed to release uncommitted idempotency lease");
        }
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
