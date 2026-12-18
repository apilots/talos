//! Reserve on the queue owner, then use the same admission and journal as Start.
use super::*;
use agent_protocol::{AgentCommandIdentity, AgentInputParams, AgentRunIntent, AgentRunParams};
use talos_types::{AgentTurnRef, QueuedMessageSource, TurnCommandStatus};
use uuid::Uuid;
impl WorkerExecution {
    pub(super) async fn try_dispatch_next(
        &self,
        auth: &NodeAuth,
        session_id: &str,
        pending: &mut Pending,
    ) -> TalosResult<Option<StartTurnResponse>> {
        let Some((binding, _)) = &pending.source else {
            return Ok(None);
        };
        if self.message_queue.list(session_id)?.messages.is_empty()
            || self
                .durable_state(&binding.context().session)
                .await?
                .active_turn
                .is_some()
        {
            return Ok(None);
        }
        if let Some(store) = &self.execution_store {
            if let Some((_, event)) = store.terminal_events(session_id, None, 1).await?.last() {
                if matches!(&event.payload,talos_agent_api::AgentEventPayload::TurnFailed(failed) if failed.error.code==ErrorCode::Cancelled)
                {
                    let queue = self.message_queue.list(session_id)?;
                    if !matches!(queue.messages.first().map(|m|&m.source),Some(QueuedMessageSource::Loop{loop_id,..}) if pending.explicit.get(loop_id)==Some(&event.identity.turn_id))
                    {
                        return Ok(None);
                    }
                }
            }
        }
        let reservation = match self.message_queue.reserve_front(session_id) {
            Ok(Some(reservation)) => reservation,
            Ok(None) => return Ok(None),
            Err(error) if error.is_code(ErrorCode::MessageQueueBusy) => return Ok(None),
            Err(error) => return Err(error),
        };
        match self
            .submit_queue_reservation(auth, pending, reservation)
            .await
        {
            Ok(result) => Ok(Some(result)),
            Err(error) if error.is_code(ErrorCode::ActiveTurnRunning) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn start_queued_message(
        &self,
        auth: &NodeAuth,
        session_id: &str,
        pending: &mut Pending,
        message_id: Option<&str>,
    ) -> TalosResult<StartTurnResponse> {
        let binding = &pending.source.as_ref().expect("bound queue").0;
        if self
            .durable_state(&binding.context().session)
            .await?
            .active_turn
            .is_some()
        {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                format!("session `{session_id}` already has an active turn"),
            ));
        }
        let reservation = match message_id {
            Some(id) => self.message_queue.reserve(session_id, id)?,
            None => self
                .message_queue
                .reserve_front(session_id)?
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        format!("message queue is empty for session `{session_id}`"),
                    )
                })?,
        };
        if reservation.source() != &QueuedMessageSource::User {
            self.message_queue.release(reservation)?;
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Automatic Loop messages are read-only.",
            ));
        }
        self.submit_queue_reservation(auth, pending, reservation)
            .await
    }

    async fn submit_queue_reservation(
        &self,
        auth: &NodeAuth,
        pending: &mut Pending,
        reservation: MessageQueueReservation,
    ) -> TalosResult<StartTurnResponse> {
        let (binding, bind) = pending.source.as_ref().expect("bound queue");
        let session_id = reservation.session_id().to_owned();
        let origin = match reservation.source() {
            QueuedMessageSource::User => None,
            QueuedMessageSource::Loop {
                loop_id,
                occurrence_id,
            } => {
                let Some(origin)=pending.loops.get(loop_id).filter(|origin|matches!(origin,AutomationTurnOrigin::Loop{occurrence_id:current,..} if current==occurrence_id)) else {
                    self.message_queue.discard(reservation)?;
                    return Err(TalosError::new(ErrorCode::Conflict,"Loop is no longer eligible for admission."));
                };
                Some(origin.clone())
            }
        };
        let request_id = format!("req_{}", Uuid::new_v4().simple());
        let turn_id = format!("turn_{}", Uuid::new_v4().simple());
        let message_id = reservation.message_id().to_owned();
        let admission = async {
            agent_protocol::validate_user_input(reservation.input())?;
            let input = agent_protocol::completed_agent_user_input(
                &turn_id,
                &message_id,
                reservation.input().clone(),
                chrono::Utc::now().timestamp(),
            )?;
            let context = AgentContext {
                turn_id: turn_id.clone(),
                ..binding.context().clone()
            };
            let subagent_limit = self.subagent_limit(&context);
            let binder = bind.clone();
            let target = turn_id.clone();
            let run = binding
                .start(
                    self,
                    auth,
                    AgentRunParams {
                        context,
                        input,
                        subagent_limit,
                        command: Some(AgentCommandIdentity {
                            command: talos_types::IdempotentCommand::TurnSubmission,
                            idempotency_key: format!("queued:{message_id}"),
                            request_id: request_id.clone(),
                        }),
                        automation_origin: origin,
                        intent: AgentRunIntent::Start,
                    },
                    Arc::new(move |auth, session| binder(auth, session, &target)),
                )
                .await?;
            run.admission.permit.consume().await?;
            let state = self
                .queue_dispatch
                .0
                .lock()
                .expect("queue dispatch lock")
                .get(&session_id)
                .cloned();
            tokio::spawn(async move {
                let mut events = run.events;
                while events.recv().await.is_some() {
                    if let Some(state) = &state {
                        state.notify();
                    }
                }
                if let Err(error)
                | Ok(agent_protocol::AgentRunSettlement::Finished {
                    result: Err(error), ..
                }) = run.settlement.recv().await
                {
                    talos_logging::report_error(&error);
                }
                if let Some(state) = state {
                    state.notify();
                }
            });
            Ok(())
        }
        .await;
        if let Err(error) = admission {
            self.message_queue.release(reservation)?;
            return Err(error);
        }
        if let QueuedMessageSource::Loop { loop_id, .. } = reservation.source() {
            pending.loops.remove(loop_id);
            pending.explicit.remove(loop_id);
        }
        self.message_queue
            .acknowledge_admission(&session_id, &message_id)?;
        Ok(StartTurnResponse {
            request_id,
            message_id: Some(message_id),
            session_id,
            turn_id,
            status: TurnCommandStatus::Accepted,
        })
    }

    pub(super) async fn steer_queued_message(
        &self,
        auth: &NodeAuth,
        binding: &BoundSession,
        message_id: &str,
        turn_id: &str,
        command: Option<AgentCommandIdentity>,
    ) -> TalosResult<()> {
        let session = &binding.context().session;
        let session_id = &session.session_id;
        let reservation = self.message_queue.reserve(session_id, message_id)?;
        let commit = async {
            if reservation.source() != &QueuedMessageSource::User {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Automatic Loop messages cannot Steer.",
                ));
            }
            if talos_types::explicit_automation_mode(reservation.input())?.is_some() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Automation activation messages must wait for their own Turn.",
                ));
            }
            agent_protocol::validate_active_turn_input(reservation.input())?;
            let identity = AgentTurnRef::new(session_id, turn_id);
            if self.durable_state(session).await?.active_turn.as_ref() != Some(&identity) {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    format!("active turn `{turn_id}` for session `{session_id}`"),
                ));
            }
            let input = agent_protocol::completed_agent_user_input(
                turn_id,
                message_id,
                reservation.input().clone(),
                chrono::Utc::now().timestamp(),
            )?;
            self.admit_input(
                auth,
                AgentInputParams {
                    command,
                    agent_id: session.agent_id.clone(),
                    identity,
                    input,
                },
                Some(&binding.peer),
            )
            .await??
            .permit
            .consume()
            .await
        }
        .await;
        match commit {
            Ok(()) => self.message_queue.commit(reservation).map(|_| ()),
            Err(error) => {
                self.message_queue.release(reservation)?;
                Err(error)
            }
        }
    }
}
