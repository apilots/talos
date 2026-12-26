//! Reserve on the queue owner, then use the same admission and journal as Start.
use super::*;
use agent_protocol::{AgentCommandIdentity, AgentInputParams, AgentRunIntent, AgentRunParams};
use talos_types::{AgentTurnRef, QueuedMessageSource, TurnCommandStatus};
use uuid::Uuid;

pub(crate) enum LocalInputSource<'a> {
    Queue(Option<&'a str>),
    Session(&'a agent_protocol::SessionInputOrigin),
}

impl TurnService {
    pub(super) async fn try_dispatch_next(
        &self,
        session_id: &str,
        pending: &mut Pending,
    ) -> TalosResult<Option<StartTurnResponse>> {
        let Some((binding, _)) = &pending.source else {
            return Ok(None);
        };
        if self.queue.messages.list(session_id)?.messages.is_empty()
            || self.core.session_gate.is_reserved(session_id)
            || self
                .core
                .durable_state(&binding.context().session)
                .await?
                .active_turn
                .is_some()
        {
            return Ok(None);
        }
        if let Some(store) = &self.core.execution_store {
            if store
                .cancelled_dispatch_boundary(session_id)
                .await?
                .is_some()
            {
                return Ok(None);
            }
        }
        let Some(reservation) = self
            .queue
            .messages
            .reserve_front(session_id, Some(&QueuedMessageSource::User))?
        else {
            return Ok(None);
        };
        match self.submit_queue_reservation(pending, reservation).await {
            Ok(result) => Ok(Some(result)),
            Err(error) if error.is_code(ErrorCode::ActiveTurnRunning) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn start_queued_message(
        &self,
        session_id: &str,
        pending: &mut Pending,
        message_id: Option<&str>,
    ) -> TalosResult<StartTurnResponse> {
        let binding = &pending.source.as_ref().expect("bound queue").0;
        if self.core.session_gate.is_reserved(session_id)
            || self
                .core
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
            Some(id) => self.queue.messages.reserve(session_id, id)?,
            None => self
                .queue
                .messages
                .reserve_front(session_id, None)?
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        format!("message queue is empty for session `{session_id}`"),
                    )
                })?,
        };
        if reservation.source() != &QueuedMessageSource::User {
            self.queue.messages.release(reservation)?;
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Automatic Loop messages are read-only.",
            ));
        }
        self.submit_queue_reservation(pending, reservation).await
    }

    async fn submit_queue_reservation(
        &self,
        pending: &mut Pending,
        reservation: MessageQueueReservation,
    ) -> TalosResult<StartTurnResponse> {
        let (binding, bind) = pending.source.as_ref().expect("bound queue");
        let result = self
            .submit_local_input(
                binding,
                bind,
                reservation.input().clone(),
                None,
                LocalInputSource::Queue(Some(reservation.message_id())),
                None,
            )
            .await;
        self.queue.messages.finish_dispatch(reservation, &result)?;
        result
    }

    pub(crate) async fn submit_local_input(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        input: talos_types::AgentUserInput,
        origin: Option<AutomationTurnOrigin>,
        source: LocalInputSource<'_>,
        before_commit: Option<crate::turns::TurnBeforeCommit>,
    ) -> TalosResult<StartTurnResponse> {
        let session_id = binding.context().session.session_id.clone();
        let request_id = format!("req_{}", Uuid::new_v4().simple());
        let turn_id = format!("turn_{}", Uuid::new_v4().simple());
        let (queued, session_input) = match source {
            LocalInputSource::Queue(id) => (id, None),
            LocalInputSource::Session(origin) => (None, Some(origin.clone())),
        };
        let message_id = queued
            .or_else(|| {
                session_input
                    .as_ref()
                    .map(|origin| origin.history.message_id.as_str())
            })
            .map(str::to_owned)
            .unwrap_or_else(|| format!("msg_{}", Uuid::new_v4().simple()));
        agent_protocol::validate_user_input(&input)?;
        let input = agent_protocol::completed_agent_user_input(
            &turn_id,
            &message_id,
            input,
            chrono::Utc::now().timestamp(),
        )?;
        let context = AgentContext {
            turn_id: turn_id.clone(),
            ..binding.context().clone()
        };
        let subagent_limit = self.core.subagent_limit(&context);
        let binder = bind.clone();
        let target = turn_id.clone();
        let completion = self
            .start_bound(
                binding,
                AgentRunParams {
                    session_input,
                    context,
                    input,
                    subagent_limit,
                    command: queued.map(|_| AgentCommandIdentity {
                        command: talos_types::IdempotentCommand::TurnSubmission,
                        idempotency_key: format!("queued:{message_id}"),
                        request_id: request_id.clone(),
                        request_hash: String::new(),
                    }),
                    automation_origin: origin,
                    intent: AgentRunIntent::Start,
                },
                Arc::new(move |session| binder(session, &target)),
                before_commit,
            )
            .await?;
        drop(completion);
        Ok(StartTurnResponse {
            request_id,
            message_id: Some(message_id),
            session_id,
            turn_id,
            status: TurnCommandStatus::Accepted,
        })
    }

    pub(super) async fn steer_queued_entry(
        &self,
        binding: &BoundSession,
        message_id: &str,
        turn_id: &str,
        command: Option<AgentCommandIdentity>,
    ) -> TalosResult<()> {
        let session = &binding.context().session;
        let session_id = &session.session_id;
        let reservation = self.queue.messages.reserve(session_id, message_id)?;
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
            if self.core.durable_state(session).await?.active_turn.as_ref() != Some(&identity) {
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
                AgentInputParams {
                    session_input: None,
                    command,
                    provider_kind: session.provider_kind,
                    bound_agent_id: session.bound_agent_id.clone(),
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
            Ok(()) => self.queue.messages.commit(reservation).map(|_| ()),
            Err(error) => {
                self.queue.messages.release(reservation)?;
                Err(error)
            }
        }
    }
}
