//! Admit automatic work through the same authorized Turn and queue as user input.
use super::{
    queue::{LocalInputSource, MessageQueueReservation},
    TurnBeforeCommit,
};
use super::{BoundSession, ExecutionCore, QueueResourceBinder, TurnService};
use agent_protocol::{AgentContext, AgentSessionContext};
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
use talos_types::{
    AgentCaller, AgentUserInput, AutomationTurnOrigin, QueuedMessage, QueuedMessageSource,
    StartTurnResponse,
};

impl TurnService {
    pub(crate) async fn run_foreground_admission<T: Send + 'static>(
        &self,
        admission: impl std::future::Future<Output = TalosResult<T>> + Send + 'static,
    ) -> TalosResult<T> {
        super::await_admission(self.delivery.track_admission()?, admission).await
    }

    pub(crate) fn authorize_automation(
        &self,
        context: &mut AgentContext,
    ) -> TalosResult<(String, bool)> {
        let peer = self.core.require_peer_id()?;
        ExecutionCore::validate_coordinator_id(&peer)?;
        context.session = self
            .core
            .validate_local_session(context.session.clone(), false)?;
        self.core.authorize_queue(&context.session)?;
        Ok((peer, self.core.is_management_only()))
    }

    pub(crate) fn bind_scheduled_automation(
        &self,
        context: AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        self.core.authorize_queue(&context.session)?;
        self.core.reuse_or_bind_session(context, peer)
    }

    pub(crate) async fn bind_automation_command(
        &self,
        context: AgentContext,
        peer: &str,
    ) -> TalosResult<(Arc<BoundSession>, QueueResourceBinder)> {
        let binder = self.live_resource_binder()?;
        let bind: QueueResourceBinder = Arc::new(move |session, _| binder(session));
        // Preserve the live authority during a Turn, use authorized settings when idle.
        let binding = if self
            .core
            .durable_state(&context.session)
            .await?
            .active_turn
            .is_some()
        {
            self.core.reuse_or_bind_session(context, peer)?
        } else {
            self.core.bind_session(context, peer)?
        };
        Ok((binding, bind))
    }

    pub(crate) fn automation_tool_binding(
        &self,
        session: &AgentSessionContext,
        caller: &AgentCaller,
    ) -> TalosResult<Arc<BoundSession>> {
        if session.provider_kind != caller.provider_kind
            || session.bound_agent_id != caller.bound_agent_id
            || session.session_id != caller.session_id
        {
            return Err(TalosError::authorization_denied());
        }
        let peer = self.core.active_caller_peer(session, caller)?;
        self.core.child_parent(session, &peer)
    }

    pub(crate) fn automation_changed(&self, session: &str) {
        self.queue.notify(session);
    }

    pub(crate) fn pending_inputs(&self, session: &str) -> TalosResult<Vec<QueuedMessage>> {
        Ok(self.queue.messages.list(session)?.messages)
    }

    pub(crate) fn is_dispatching_input(&self, session: &str, message: &str) -> TalosResult<bool> {
        self.queue.messages.is_reserved(message, session)
    }

    pub(crate) fn enqueue_loop_occurrence(
        &self,
        session: &str,
        loop_id: &str,
        input: AgentUserInput,
    ) -> TalosResult<()> {
        self.core
            .with_queue_write(|| {
                self.queue.messages.add_loop(
                    session,
                    input,
                    loop_id.to_owned(),
                    format!("occ_{}", uuid::Uuid::now_v7().simple()),
                )
            })
            .map(|queue| self.queue.publish(session, queue.revision))
    }

    pub(crate) fn withdraw_loop(&self, session: &str, loop_id: &str) -> TalosResult<()> {
        self.queue.messages.remove_loop(session, loop_id)?;
        self.queue
            .publish(session, self.queue.messages.list(session)?.revision);
        Ok(())
    }

    pub(crate) async fn dispatch_user_queue_if_head(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
    ) -> TalosResult<bool> {
        self.execution()
            .dispatch_user_queue_if_head(binding, bind)
            .await
    }

    pub(crate) async fn submit_goal(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        input: AgentUserInput,
        origin: AutomationTurnOrigin,
        before_commit: TurnBeforeCommit,
    ) -> TalosResult<StartTurnResponse> {
        self.execution()
            .submit_local_input(
                binding,
                bind,
                input,
                Some(origin),
                LocalInputSource::Queue(None),
                Some(before_commit),
            )
            .await
    }

    /// Check the exact occurrence under the dispatch lock. Skill lookup runs unlocked.
    pub(crate) async fn reserve_loop(
        &self,
        session: &str,
        loop_id: &str,
        occurrence_id: &str,
    ) -> TalosResult<Option<MessageQueueReservation>> {
        let _pending = self.queue.lock_dispatch(session).await;
        self.queue.messages.reserve_front(
            session,
            Some(&QueuedMessageSource::Loop {
                loop_id: loop_id.into(),
                occurrence_id: occurrence_id.into(),
            }),
        )
    }

    pub(crate) async fn finish_loop_dispatch(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        reserved: MessageQueueReservation,
        prepared: TalosResult<Option<(AgentUserInput, AutomationTurnOrigin, TurnBeforeCommit)>>,
    ) -> TalosResult<bool> {
        let id = &binding.context().session.session_id;
        let mut pending = self.queue.lock_dispatch(id).await;
        let result = match prepared {
            Ok(Some((input, origin, before_commit))) => {
                self.execution()
                    .submit_local_input(
                        binding,
                        bind,
                        input,
                        Some(origin),
                        LocalInputSource::Queue(Some(reserved.message_id())),
                        Some(before_commit),
                    )
                    .await
            }
            Ok(None) => {
                self.queue.messages.discard(reserved)?;
                let queue = self.queue.messages.list(id)?;
                pending.clear_source_if_empty(queue.messages.is_empty());
                self.queue.publish(id, queue.revision);
                pending.notify();
                return Ok(false);
            }
            Err(error) => Err(error),
        };
        self.queue.messages.finish_dispatch(reserved, &result)?;
        let queue = self.queue.messages.list(id)?;
        pending.clear_source_if_empty(queue.messages.is_empty());
        self.queue.publish(id, queue.revision);
        pending.notify();
        result.map(|_| true)
    }
}
