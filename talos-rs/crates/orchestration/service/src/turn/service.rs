use std::{sync::Arc, time::Duration};

use agent_protocol::{AgentRunIntent, AgentRunParams, AgentRunSettlement, KeyedLocks};
use talos_agent_api::{
    AgentEventPayload as CanonicalAgentEventPayload, AgentTurnRef, AgentUserInput,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    SessionInfo, StartTurnRequest, StartTurnResponse, TurnCommandStatus, UserActionResponse,
    UserActionState,
};
use tokio::sync::oneshot;
use {tracing::error, uuid::Uuid};

pub(crate) use message_queue::QueueRoute;

use super::{
    retry_idempotency_key, start_turn_hash, turn_submission_hash, validate_retry_request,
    validate_user_input, AgentExecutionDriver, PreparedTurnSubmission, TurnRetryParams,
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
pub(crate) use git_placement::PlacementAccepted;

#[derive(Clone)]
pub(crate) struct TurnService {
    pub(crate) execution: AgentExecutionDriver,
    pub(crate) automation: Arc<std::sync::OnceLock<AutomationRoute>>,

    pub(crate) message_queue: QueueRoute,
    execution_gate: Arc<KeyedLocks>,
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

fn admission_conflict(error: &TalosError) -> bool {
    matches!(
        error.error_code(),
        ErrorCode::ActiveTurnRunning | ErrorCode::Conflict | ErrorCode::IdempotencyConflict
    )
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

    pub(crate) async fn clear_session(
        &self,
        session: SessionRecord,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<SessionInfo> {
        let context = self
            .execution
            .sessions
            .build_agent_session_context(&session)
            .await?;
        self.execution
            .maintain_session(
                context,
                expected,
                crate::turn::agent_execution::SessionMaintenance::Clear,
            )
            .await?;
        let record = self.execution.sessions.resolve_settings(session).await?;
        self.execution.sessions.session_info(&record).await
    }

    pub(crate) async fn retire_session(
        &self,
        session: &SessionRecord,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let context = self
            .execution
            .sessions
            .build_agent_session_context(session)
            .await?;
        self.execution
            .maintain_session(
                context,
                expected,
                crate::turn::agent_execution::SessionMaintenance::Retire,
            )
            .await
    }

    pub(crate) async fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> TalosResult<agent_protocol::DreamMemoryResult> {
        self.execution.form_dream_memory(params).await
    }

    pub(crate) async fn fork_session_history(
        &self,
        binding: &SessionRecord,
        source_session_id: &str,
        child_exists: bool,
        child_id: &str,
        at_turn_id: String,
    ) -> TalosResult<(SessionRecord, i64)> {
        let context = self
            .execution
            .sessions
            .build_agent_session_context(binding)
            .await?;
        let source = agent_protocol::AgentSessionContext {
            session_id: source_session_id.to_owned(),
            ..context.clone()
        };
        let target = agent_protocol::AgentSessionContext {
            session_id: child_id.to_owned(),
            ..context
        };
        let copied_through = self
            .execution
            .fork_session_history(agent_protocol::AgentSessionForkParams {
                source: source.clone(),
                target,
                at_turn_id,
            })
            .await?;
        self.execution
            .sessions
            .insert_forked_session(binding, &source, child_exists, child_id, copied_through)
            .await
    }

    pub(crate) async fn session_send(
        &self,
        session: &SessionRecord,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        let context = self
            .execution
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
            .await?;
        let owner = self.execution.sessions.workspace_user_id(session).await?;
        self.execution
            .session_send_command(context, owner, request)
            .await
    }

    /// The journal reader may discover subagent children. Keep the link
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
    pub fn new(execution: AgentExecutionDriver, execution_gate: Arc<KeyedLocks>) -> Self {
        Self {
            message_queue: QueueRoute::new(),
            execution,
            automation: Default::default(),

            execution_gate,
            session_owner: Default::default(),
            scan_policy: Default::default(),
        }
    }

    pub(crate) fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        *self.session_owner.write().expect("session owner lock") = Some(owner.clone());
        self.execution.set_session_owner(owner);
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
        let session_id = session.id.clone();
        let sessions = &self.execution.sessions;
        let outcome = self
            .execution
            .compact(identity.clone(), async move {
                sessions.build_agent_context(&session, identity).await
            })
            .await?;
        let settlement = self.recover_pending_settlements(&session_id).await;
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

    pub(crate) fn prepare_start_turn(
        &self,
        request: &StartTurnRequest,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
        key: Option<&str>,
    ) -> TalosResult<PreparedTurnSubmission> {
        if key.is_some_and(|k| k.trim().is_empty()) {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Idempotency-Key must not be empty",
            ));
        }
        Ok(Self::prepare_submission(
            key.map(|key| {
                start_turn_hash(request, provider_kind, bound_agent_id).map(|hash| (key, hash))
            })
            .transpose()?,
        ))
    }

    fn prepare_submission(key: Option<(&str, String)>) -> PreparedTurnSubmission {
        let request_id = format!("req_{}", Uuid::new_v4().simple());
        PreparedTurnSubmission {
            command: key.map(|(key, request_hash)| agent_protocol::AgentCommandIdentity {
                command: talos_types::IdempotentCommand::TurnSubmission,
                idempotency_key: key.to_owned(),
                request_hash,
                request_id: request_id.clone(),
            }),
            request_id,
            turn_id: format!("turn_{}", Uuid::new_v4().simple()),
            message_id: format!("msg_{}", Uuid::new_v4().simple()),
        }
    }

    async fn command_replay(
        &self,
        session: &SessionRecord,
        command: &agent_protocol::AgentCommandIdentity,
    ) -> TalosResult<Option<agent_protocol::CommandReplay>> {
        let sessions = &self.execution.sessions;
        sessions.ensure_execution_supported(&session.id).await?;
        let environment = sessions
            .local_environment(talos_types::LOCAL_COMPUTER_ID, &session.user_id)
            .await?;
        let namespace = sessions.workspace_user_id(session).await?;
        let reply = environment
            .command_replay(
                crate::session::SessionService::environment_context(
                    &namespace,
                    Some(session.workspace_id.clone()),
                ),
                agent_protocol::CommandReplayRequest {
                    session_id: session.id.clone(),
                    provider_kind: session.provider_kind,
                    bound_agent_id: session.bound_agent_id.clone(),
                    key: command.idempotency_key.clone(),
                    request_hash: command.request_hash.clone(),
                    turn_input: command.command == talos_types::IdempotentCommand::TurnInput,
                },
            )
            .await?;
        Ok((!reply.request_id.is_empty()).then_some(reply))
    }

    pub(crate) async fn replay_start_turn(
        &self,
        session: &SessionRecord,
        prepared: &PreparedTurnSubmission,
    ) -> TalosResult<Option<StartTurnResponse>> {
        let Some(command) = &prepared.command else {
            return Ok(None);
        };
        self.replay_submission(session, command).await
    }

    async fn replay_submission(
        &self,
        session: &SessionRecord,
        command: &agent_protocol::AgentCommandIdentity,
    ) -> TalosResult<Option<StartTurnResponse>> {
        let Some(reply) = self.command_replay(session, command).await? else {
            return Ok(None);
        };
        if let Err(error) = self.reconcile_execution_events(&session.id).await {
            // The execution runtime already committed this command. A failed presentation
            // acknowledgement cannot turn its accepted replay into a rejection.
            talos_logging::report_error(&error);
            let service = self.clone();
            let id = session.id.clone();
            self.execution.spawn_delivery(async move {
                service.retry_execution_delivery(&id, true).await;
            });
        }
        Ok(Some(StartTurnResponse {
            request_id: reply.request_id,
            message_id: Some(reply.message_id),
            session_id: session.id.clone(),
            turn_id: reply.turn_id,
            status: TurnCommandStatus::Accepted,
        }))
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
        let ownership = self.pin_session(&session.id)?;
        let session_id = session.id.clone();
        let PreparedTurnSubmission {
            request_id,
            turn_id,
            message_id,
            command,
        } = prepared;
        // Placement runs before admission. Reuse the placement operation and its
        // timeline notices if the client retries before a Turn exists.
        let turn_id = match (&submission.git_placement, &command) {
            (Some(_), Some(key)) => {
                use sha2::{Digest, Sha256};
                let generation = self
                    .execution
                    .sessions
                    .product_history_generation(&session_id)
                    .await?;
                let mut hash = Sha256::new();
                hash.update(session_id.as_bytes());
                hash.update(generation.to_le_bytes());
                hash.update(key.idempotency_key.as_bytes());
                let digest = format!("{:x}", hash.finalize());
                format!("turn_{digest:.32}")
            }
            _ => turn_id,
        };
        let identity = AgentTurnRef::new(&session_id, &turn_id);
        let submitted_at = chrono::Utc::now().timestamp();
        let replay = command.clone();
        let mut placement_completed = false;
        let prepare = async {
            let _admission_guard = self
                .execution_gate
                .for_key(talos_types::LOCAL_COMPUTER_ID)
                .read_owned()
                .await;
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
                command,
                automation_origin: None,
                context,
                input,
                intent: submission.intent,
            })
        };
        let execution_result = self
            .execution
            .start(identity.clone(), prepare)
            .await
            .map_err(|error| {
                if placement_completed {
                    PlacementAccepted::mark(error)
                } else {
                    error
                }
            });
        if let (Err(error), Some(command)) = (&execution_result, replay) {
            if admission_conflict(error) {
                self.execution.wait_for_admission(&session_id).await;
                if let Some(reply) = self.replay_submission(&session, &command).await? {
                    return Ok(reply);
                }
            }
        }
        let completion = execution_result?;
        self.spawn_turn_completion(identity, completion, ownership);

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
        _actor: &crate::Actor,
        session: SessionRecord,
        request: TurnRetryParams,
    ) -> TalosResult<StartTurnResponse> {
        validate_retry_request(&request)?;
        validate_user_input(&request.input)?;
        let idempotency_key = retry_idempotency_key(&request);
        let hash = turn_submission_hash(&session.id, &request.input)?;
        let sessions = &self.execution.sessions;
        sessions.ensure_execution_supported(&session.id).await?;
        let prepared = Self::prepare_submission(Some((&idempotency_key, hash)));
        if let Some(response) = self.replay_start_turn(&session, &prepared).await? {
            return Ok(response);
        }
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

    pub(crate) fn session_gate(&self) -> &crate::turn::session_gate::SessionGate {
        self.execution.session_gate()
    }

    pub(crate) async fn run_session_maintenance<T, F, Fut>(
        &self,
        session_id: &str,
        operation: F,
    ) -> TalosResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = TalosResult<T>>,
    {
        let reservation = self
            .execution
            .session_gate()
            .reserve_maintenance_ingress(session_id)?;
        let token = reservation.token();
        crate::turn::session_gate::with_maintenance_token(token, async move {
            let _reservation = reservation;
            operation().await
        })
        .await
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
        match self.run_session_maintenance(session_id, operation).await {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is_code(talos_error::ErrorCode::ActiveTurnRunning) => Ok(None),
            Err(error) => Err(error),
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
