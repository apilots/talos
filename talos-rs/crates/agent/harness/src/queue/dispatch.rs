//! Reserve on the queue owner, then use the same admission and journal as Start.
use super::*;
use agent_protocol::{AgentCommandIdentity, AgentInputParams, AgentRunIntent, AgentRunParams};
use talos_types::{AgentTurnRef, QueuedMessageSource, TurnCommandStatus};
use uuid::Uuid;

pub enum LocalInputSource<'a> {
    Delegated(
        Option<agent_protocol::ChildStart>,
        Option<AgentCommandIdentity>,
    ),
    Side(AgentCommandIdentity, Option<agent_protocol::ForkContext>),
    Queue(Option<&'a str>),
    Worktree(&'a str),
    Session(&'a agent_protocol::SessionInputOrigin),
    Agent {
        origin: &'a agent_protocol::AgentInputOrigin,
        command: AgentCommandIdentity,
        created_at: i64,
    },
}

impl Execution {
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
            if store.pending_switch(session_id).await?.is_some() {
                return Ok(None);
            }
            if crate::settlement::is_primary_context(binding.context())
                && store
                    .has_unsettled_terminal(&binding.context().session)
                    .await?
            {
                return Ok(None);
            }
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
        if let Some(store) = &self.core.execution_store {
            if store.pending_switch(session_id).await?.is_some() {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "Wait for the pending checkout change before starting queued input.",
                ));
            }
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

    pub async fn submit_local_input(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        input: talos_types::AgentUserInput,
        origin: Option<AutomationTurnOrigin>,
        source: LocalInputSource<'_>,
        before_commit: Option<crate::TurnBeforeCommit>,
    ) -> TalosResult<StartTurnResponse> {
        let session_id = binding.context().session.session_id.clone();
        let (request_id, turn_id);
        let fresh_ids = || {
            (
                format!("req_{}", Uuid::new_v4().simple()),
                format!("turn_{}", Uuid::new_v4().simple()),
            )
        };
        let mut timestamp = chrono::Utc::now().timestamp();
        let mut session_input = None;
        let mut agent_origin = None;
        let mut child_start = None;
        let (message_id, command) = match source {
            LocalInputSource::Delegated(seed, command) => {
                child_start = seed.map(Arc::new);
                if before_commit.is_none()
                    || !matches!(
                        binding.context().tree_identity,
                        talos_types::SessionTreeIdentity::Subagent { side: None, .. }
                    )
                {
                    return Err(TalosError::authorization_denied());
                }
                let (fresh_request_id, fresh_turn_id) = fresh_ids();
                request_id = command
                    .as_ref()
                    .map_or(fresh_request_id, |command| command.request_id.clone());
                turn_id = fresh_turn_id;
                (format!("msg_{}", Uuid::new_v4().simple()), command)
            }
            LocalInputSource::Side(command, seed) => {
                child_start = seed.map(|seed| {
                    Arc::new(agent_protocol::ChildStart {
                        inherited: Some(seed),
                    })
                });
                if binding.context().tree_identity.side().is_none() {
                    return Err(TalosError::authorization_denied());
                }
                request_id = command.request_id.clone();
                turn_id = format!("turn_{}", Uuid::new_v4().simple());
                (format!("msg_{}", Uuid::new_v4().simple()), Some(command))
            }
            LocalInputSource::Worktree(operation) => {
                turn_id = format!("turn_switch_{operation}");
                request_id = format!("switch_{operation}");
                (
                    format!("msg_switch_{operation}"),
                    Some(AgentCommandIdentity {
                        command: talos_types::IdempotentCommand::TurnSubmission,
                        idempotency_key: format!("switch:{operation}"),
                        request_id: request_id.clone(),
                        request_hash: operation.to_owned(),
                    }),
                )
            }
            LocalInputSource::Queue(id) => {
                (request_id, turn_id) = fresh_ids();
                let command = id.map(|message_id| AgentCommandIdentity {
                    command: talos_types::IdempotentCommand::TurnSubmission,
                    idempotency_key: format!("queued:{message_id}"),
                    request_id: request_id.clone(),
                    request_hash: String::new(),
                });
                (
                    id.map(str::to_owned)
                        .unwrap_or_else(|| format!("msg_{}", Uuid::new_v4().simple())),
                    command,
                )
            }
            LocalInputSource::Session(source) => {
                (request_id, turn_id) = fresh_ids();
                session_input = Some(source.clone());
                (source.history.message_id.clone(), None)
            }
            LocalInputSource::Agent {
                origin: source,
                command,
                created_at,
            } => {
                if origin.is_some()
                    || command.request_hash.is_empty()
                    || binding.context().session.session_kind == talos_types::SessionKind::Standard
                {
                    return Err(TalosError::authorization_denied());
                }
                agent_origin = Some(source.clone());
                request_id = command.request_id.clone();
                turn_id = format!("turn_{}", source.operation_id);
                timestamp = created_at;
                (format!("msg_{}", source.operation_id), Some(command))
            }
        };
        agent_protocol::validate_user_input(&input)?;
        let input =
            agent_protocol::completed_agent_user_input(&turn_id, &message_id, input, timestamp)?;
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
                    child_start,
                    session_input,
                    agent_origin,
                    context,
                    input,
                    subagent_limit,
                    command,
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
                    agent_origin: None,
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
