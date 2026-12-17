use std::time::Duration;

use talos_agent_api::{AgentUserContent, AgentUserInput};
use talos_error::{TalosError, TalosResult};
use talos_store::session::{
    CommandLease, CommandReservation, IdempotencyReservation, IdempotentCommand, SessionRecord,
};
use talos_types::{StartTurnRequest, StartTurnResponse};
use {tracing::error, uuid::Uuid};

use super::super::{
    start_response_from_idempotency_record, start_turn_hash, turn_submission_hash,
    validate_user_input, PreparedTurnSubmission, StartTurnReservation,
};
use super::TurnService;

pub(super) const TURN_SUBMISSION_LEASE_MS: i64 = 30_000;

pub(in crate::turn) struct TurnSubmission {
    pub(in crate::turn) queue_message_id: Option<String>,
    pub(in crate::turn) origin: Option<talos_types::AutomationTurnOrigin>,
    pub(in crate::turn) delivery_input: Option<String>,
    pub(in crate::turn) input: AgentUserInput,
    pub(in crate::turn) retry_of_message_id: Option<String>,
    pub(in crate::turn) git_placement: Option<talos_types::GitPlacement>,
}

pub(super) struct PreparedExecutionSubmission {
    pub(super) ownership: Option<talos_run_control::SessionLease>,
    pub(super) _delivery_gate_guard: Option<super::queue_priority::EmbeddedSessionDeliveryGuard>,
    pub(super) _automation_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    pub(super) _admission_guard: tokio::sync::OwnedRwLockReadGuard<()>,
    pub(super) request_id: String,
    pub(super) turn_id: String,
    pub(super) message_id: String,
    pub(super) command_lease: Option<CommandLease>,
    pub(super) input: AgentUserInput,
    pub(super) origin: Option<talos_types::AutomationTurnOrigin>,
    pub(super) delivery_input: Option<String>,
    pub(super) git_placement: Option<talos_types::GitPlacement>,
}

pub(super) enum SubmissionPreparation {
    Ready(Box<PreparedExecutionSubmission>),
    Completed(StartTurnResponse),
}

struct SubmissionIds {
    request_id: String,
    turn_id: String,
    message_id: String,
    command_lease: Option<CommandLease>,
}

impl SubmissionIds {
    fn from_submission(
        submission: &TurnSubmission,
        prepared: Option<PreparedTurnSubmission>,
    ) -> (Self, bool) {
        if let Some(prepared) = prepared {
            (
                Self {
                    request_id: prepared.request_id,
                    turn_id: prepared.turn_id,
                    message_id: prepared.message_id,
                    command_lease: prepared.command,
                },
                true,
            )
        } else {
            let message_id = if let Some(delivery_id) = &submission.delivery_input {
                delivery_id.clone()
            } else {
                submission
                    .queue_message_id
                    .clone()
                    .unwrap_or_else(|| format!("msg_{}", Uuid::new_v4().simple()))
            };
            (
                Self {
                    request_id: format!("req_{}", Uuid::new_v4().simple()),
                    turn_id: format!("turn_{}", Uuid::new_v4().simple()),
                    message_id,
                    command_lease: None,
                },
                false,
            )
        }
    }
}

impl TurnService {
    pub(crate) async fn reserve_start_turn(
        &self,
        request: &StartTurnRequest,
        idempotency_key: Option<&str>,
        wake_wait: Duration,
    ) -> TalosResult<StartTurnReservation> {
        let command = idempotency_key
            .map(|key| start_turn_hash(request).map(|hash| (key, hash)))
            .transpose()?;
        self.reserve_turn_submission(&request.session_id, command, None, wake_wait)
            .await
    }

    pub(in crate::turn) async fn reserve_turn_submission(
        &self,
        session_id: &str,
        command: Option<(&str, String)>,
        delivery_input: Option<&str>,
        wake_wait: Duration,
    ) -> TalosResult<StartTurnReservation> {
        let delivery_input = delivery_input
            .map(|delivery_id| {
                if delivery_id.trim().is_empty() {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "Session delivery_input cannot be empty.",
                    ));
                }
                Ok(delivery_id.to_owned())
            })
            .transpose()?;
        let ids = SubmissionIds {
            request_id: format!("req_{}", Uuid::new_v4().simple()),
            turn_id: format!("turn_{}", Uuid::new_v4().simple()),
            message_id: delivery_input
                .clone()
                .unwrap_or_else(|| format!("msg_{}", Uuid::new_v4().simple())),
            command_lease: None,
        };
        let Some((key, request_hash)) = command else {
            return Ok(StartTurnReservation::Ready(PreparedTurnSubmission {
                request_id: ids.request_id,
                turn_id: ids.turn_id,
                message_id: ids.message_id,
                delivery_input,
                command: None,
            }));
        };
        if key.trim().is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Idempotency-Key must not be empty",
            ));
        }
        self.reserve_idempotency_command(
            session_id,
            key.to_string(),
            request_hash,
            &ids,
            delivery_input.as_deref(),
            wake_wait,
        )
        .await
    }

    pub(crate) async fn release_start_turn(&self, prepared: PreparedTurnSubmission) {
        self.release_command(prepared.command).await;
    }

    pub(super) async fn release_command(&self, command: Option<CommandLease>) {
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

    async fn reserve_idempotency_command(
        &self,
        session_id: &str,
        idempotency_key: String,
        request_hash: String,
        ids: &SubmissionIds,
        delivery_input: Option<&str>,
        wake_wait: Duration,
    ) -> TalosResult<StartTurnReservation> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let reservation = self
            .execution
            .reserve_command(CommandReservation {
                session_id: session_id.to_owned(),
                command: IdempotentCommand::TurnSubmission,
                idempotency_key,
                request_hash,
                request_id: ids.request_id.clone(),
                turn_id: ids.turn_id.clone(),
                message_id: ids.message_id.clone(),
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
                if delivery_input.is_some_and(|delivery_id| command.message_id != delivery_id) {
                    self.release_command(Some(command)).await;
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "Reserved idempotency message_id does not match delivery_input.",
                    ));
                }
                Ok(StartTurnReservation::Ready(PreparedTurnSubmission {
                    request_id: command.request_id.clone(),
                    turn_id: command.turn_id.clone(),
                    message_id: command.message_id.clone(),
                    delivery_input: delivery_input.map(str::to_owned),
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

    pub(super) async fn prepare_turn_submission(
        &self,
        session: &SessionRecord,
        mut submission: TurnSubmission,
        idempotency_key: Option<String>,
        mut prepared: Option<PreparedTurnSubmission>,
    ) -> TalosResult<SubmissionPreparation> {
        if let Err(error) = validate_submission_origin_and_identity(&submission, prepared.as_ref())
        {
            if let Some(prepared) = prepared.take() {
                self.release_start_turn(prepared).await;
            }
            return Err(error);
        }

        // Recover before taking the gates used by terminal product settlement.
        // Keep the same file lock from recovery through new execution.
        let ownership = async {
            let ownership = self.pin_session(&session.id)?;
            if ownership.is_some() && submission.retry_of_message_id.is_none() {
                self.recover_if_orphan(session).await?;
            }
            Ok(ownership)
        }
        .await;
        let ownership = match ownership {
            Ok(ownership) => ownership,
            Err(error) => {
                if let Some(prepared) = prepared.take() {
                    self.release_start_turn(prepared).await;
                }
                return Err(error);
            }
        };

        let (mut ids, has_prepared) = SubmissionIds::from_submission(&submission, prepared.take());
        let _delivery_gate_guard =
            if submission.origin.is_some() && self.uses_embedded_queue_priority(session) {
                match self.try_acquire_session_delivery_gate(&session.id) {
                    Some(guard) => Some(guard),
                    None => {
                        self.release_command(ids.command_lease.take()).await;
                        return Err(TalosError::new(
                            talos_error::ErrorCode::Conflict,
                            "A local Session delivery is currently being admitted.",
                        ));
                    }
                }
            } else {
                None
            };
        if _delivery_gate_guard.is_some() {
            // Refresh before taking the automation mutex so projection/queue-priority
            // updates never run under the automation guard, while the delivery gate and
            // SessionOwner pin serialize against local deliveries through admission.
            if let Err(error) = self.refresh_active_turn(session).await {
                self.release_command(ids.command_lease.take()).await;
                return Err(error);
            }
        }
        let automation = self.automation.get().cloned();
        let _automation_guard = if let Some(automation) = automation.as_ref() {
            Some(automation.lock(&session.id).await)
        } else {
            None
        };
        if let Some(automation) = automation.as_ref() {
            if let Err(error) = self
                .prepare_automation_input(session, automation, &mut submission)
                .await
            {
                self.release_command(ids.command_lease.take()).await;
                return Err(error);
            }
        }

        let _admission_guard = self
            .execution_gate
            .for_node(&session.execution_node_id)
            .read_owned()
            .await;
        enum AdmissionPreflight {
            Proceed,
            Completed(StartTurnResponse),
        }
        let admission_preflight: TalosResult<AdmissionPreflight> = async {
            validate_user_input(&submission.input)?;
            if let (false, Some(key)) = (has_prepared, idempotency_key) {
                let request_hash = turn_submission_hash(
                    &session.id,
                    &submission.input,
                    submission.origin.as_ref(),
                    submission.delivery_input.as_deref(),
                )?;
                match self
                    .reserve_idempotency_command(
                        &session.id,
                        key,
                        request_hash,
                        &ids,
                        submission.delivery_input.as_deref(),
                        Duration::ZERO,
                    )
                    .await?
                {
                    StartTurnReservation::Ready(reserved) => {
                        ids.request_id = reserved.request_id;
                        ids.turn_id = reserved.turn_id;
                        ids.message_id = reserved.message_id;
                        ids.command_lease = reserved.command;
                    }
                    StartTurnReservation::Completed(response) => {
                        return Ok(AdmissionPreflight::Completed(response));
                    }
                }
            }
            match submission.retry_of_message_id.as_deref() {
                Some(retry_of_message_id) => {
                    self.validate_retry_attempt(session, retry_of_message_id)
                        .await?
                }
                None => self.reject_active_turn(&session.id).await?,
            }
            Ok(AdmissionPreflight::Proceed)
        }
        .await;
        match admission_preflight {
            Ok(AdmissionPreflight::Proceed) => Ok(SubmissionPreparation::Ready(Box::new(
                PreparedExecutionSubmission {
                    ownership,
                    _delivery_gate_guard,
                    _automation_guard,
                    _admission_guard,
                    request_id: ids.request_id,
                    turn_id: ids.turn_id,
                    message_id: ids.message_id,
                    command_lease: ids.command_lease,
                    input: submission.input,
                    origin: submission.origin,
                    delivery_input: submission.delivery_input,
                    git_placement: submission.git_placement,
                },
            ))),
            Ok(AdmissionPreflight::Completed(response)) => {
                Ok(SubmissionPreparation::Completed(response))
            }
            Err(error) => {
                self.release_command(ids.command_lease.take()).await;
                Err(error)
            }
        }
    }

    async fn prepare_automation_input(
        &self,
        session: &SessionRecord,
        automation: &crate::automation::goal_loop::SessionAutomationService,
        submission: &mut TurnSubmission,
    ) -> TalosResult<()> {
        match (
            submission.origin.as_ref(),
            submission.delivery_input.as_ref(),
        ) {
            (Some(origin), None) => {
                if !self
                    .can_dispatch_automation(
                        &session.id,
                        &crate::automation::goal_loop::automation_object(origin),
                    )
                    .await?
                {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "Automatic work must wait for an explicit request after cancellation.",
                    ));
                }
                // Recheck after asynchronous Skill resolution under the same owner gate
                // used by User enqueue. An unadmitted automatic turn never jumps User work.
                let waiting = self.message_queue.list(&session.id)?.messages;
                let human_waiting = waiting
                    .iter()
                    .any(|message| message.source == talos_types::QueuedMessageSource::User);
                if human_waiting
                    || (matches!(origin, talos_types::AutomationTurnOrigin::Goal { .. })
                        && !waiting.is_empty())
                {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "Automatic work must wait for queued User messages.",
                    ));
                }
                if self.has_pending_session_delivery(session).await? {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "Automatic work must wait for pending Session deliveries.",
                    ));
                }
            }
            (None, Some(_)) => {
                // Deliveries bypass shared-queue fallback and user automation normalization.
            }
            (None, None) => {
                automation
                    .validate_user_input(
                        &session.id,
                        &submission.input,
                        submission.queue_message_id.as_deref(),
                    )
                    .await?;
                let normalized = automation
                    .normalize_activation(
                        session,
                        std::mem::replace(
                            &mut submission.input,
                            AgentUserInput { content: vec![] },
                        ),
                    )
                    .await?;
                submission.input = normalized;
            }
            (Some(_), Some(_)) => unreachable!("dual origins rejected above"),
        }
        Ok(())
    }

    async fn reject_active_turn(&self, session_id: &str) -> TalosResult<()> {
        if self.canonical_active_turn(session_id).await?.is_none() {
            return Ok(());
        }
        Err(TalosError::new(
            talos_error::ErrorCode::ActiveTurnRunning,
            "A turn is already active for this session; reconnect to the existing event stream instead."
                .to_string(),
        ))
    }
}

fn validate_submission_origin_and_identity(
    submission: &TurnSubmission,
    prepared: Option<&PreparedTurnSubmission>,
) -> TalosResult<()> {
    if submission.origin.is_some() && submission.delivery_input.is_some() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Turn submission cannot carry both automation origin and delivery input.",
        ));
    }
    if let Some(delivery_id) = submission.delivery_input.as_deref() {
        let invalid_delivery = if delivery_id.trim().is_empty() {
            Some("Session delivery_input cannot be empty.")
        } else if submission.queue_message_id.is_some() {
            Some("Session deliveries cannot use the shared message queue.")
        } else if submission.retry_of_message_id.is_some() {
            Some("Session deliveries cannot retry a previous Turn.")
        } else if prepared.is_some_and(|prepared| {
            prepared.message_id != delivery_id
                || prepared.delivery_input.as_deref() != Some(delivery_id)
        }) {
            Some("Prepared delivery identity must match delivery_id.")
        } else if submission.input.content.iter().any(|item| {
            matches!(
                item,
                AgentUserContent::SkillSelection { name, .. }
                    if matches!(name.trim(), "goal" | "loop")
            )
        }) {
            Some("Session delivery cannot select automation skills.")
        } else if submission
            .input
            .content
            .iter()
            .any(|item| matches!(item, AgentUserContent::UserActionResponse { .. }))
        {
            Some("Session delivery cannot resolve a pending UserAction.")
        } else {
            None
        };
        if let Some(reason) = invalid_delivery {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                reason,
            ));
        }
    } else if prepared.is_some_and(|prepared| prepared.delivery_input.is_some()) {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Prepared delivery submission requires delivery_input.",
        ));
    }
    Ok(())
}
