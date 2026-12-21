//! Reserve on the queue owner, then use the same admission and journal as Start.
use super::*;
use agent_protocol::{AgentCommandIdentity, AgentInputParams, AgentRunIntent, AgentRunParams};
use talos_types::{AgentTurnRef, QueuedMessageSource, TurnCommandStatus};
use uuid::Uuid;

pub(crate) enum LocalInputSource<'a> {
    Queue(Option<&'a str>),
    Session(&'a agent_protocol::SessionInputOrigin),
}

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
        if self.execution_store.is_some()
            && self
                .automation_service()?
                .cancelled_dispatch_boundary(session_id)
                .await?
                .is_some()
        {
            return Ok(None);
        }
        let Some(reservation) = self
            .message_queue
            .reserve_front(session_id, Some(&QueuedMessageSource::User))?
        else {
            return Ok(None);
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
                .reserve_front(session_id, None)?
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
        let result = self
            .submit_local_input(
                auth,
                binding,
                bind,
                reservation.input().clone(),
                None,
                LocalInputSource::Queue(Some(reservation.message_id())),
            )
            .await;
        self.message_queue.finish_dispatch(reservation, &result)?;
        result
    }

    pub(crate) async fn submit_local_input(
        &self,
        auth: &NodeAuth,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        input: talos_types::AgentUserInput,
        origin: Option<AutomationTurnOrigin>,
        source: LocalInputSource<'_>,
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
        let subagent_limit = self.subagent_limit(&context);
        let binder = bind.clone();
        let target = turn_id.clone();
        let automatic = origin.is_some();
        let run = binding
            .start(
                self,
                auth,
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
                Arc::new(move |auth, session| binder(auth, session, &target)),
            )
            .await?;
        run.admission.permit.consume().await?;
        if automatic {
            if let Some(policy) = self.automation.get() {
                policy.emit(&session_id);
            }
        }
        tokio::spawn(async move {
            let mut events = run.events;
            while events.recv().await.is_some() {}
            if let Err(error)
            | Ok(agent_protocol::AgentRunSettlement::Finished {
                result: Err(error), ..
            }) = run.settlement.recv().await
            {
                talos_logging::report_error(&error);
            }
        });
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
                    session_input: None,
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
