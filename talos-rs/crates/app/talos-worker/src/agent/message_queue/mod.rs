mod service;

pub(crate) use service::MessageQueueReservation;
pub use service::SessionMessageQueueService;

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

mod dispatch;

use super::session::BoundSession;
use crate::ingress::{QueueResourceBinder, WorkerExecution};
use agent_protocol::{AgentContext, NodeAuth, QueueCommand, QueueReply};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AutomationTurnOrigin, StartTurnResponse};
use tokio::sync::watch;

#[derive(Clone, Default)]
pub(crate) struct Dispatches(Arc<Mutex<HashMap<String, Arc<SessionDispatch>>>>);

#[derive(Default)]
struct Pending {
    // Another process sharing TALOS_HOME cannot dispatch automatic work while
    // this process owns a User input. The OS releases this lease on crash.
    user_lease: Option<talos_run_control::SessionLease>,
    source: Option<(Arc<BoundSession>, QueueResourceBinder)>,
}

struct SessionDispatch {
    dispatching: std::sync::atomic::AtomicUsize,
    pending: Arc<tokio::sync::Mutex<Pending>>,
    changed: watch::Sender<u64>,
}
impl Default for SessionDispatch {
    fn default() -> Self {
        Self {
            pending: Default::default(),
            dispatching: Default::default(),
            changed: watch::channel(0).0,
        }
    }
}
// Automatic starts can visit Sessions that never open a queue. Do not
// retain an empty dispatch entry once the final waiter releases the lock.
struct PriorityGuard<'a> {
    dispatches: &'a Dispatches,
    id: &'a str,
    state: Arc<SessionDispatch>,
    pending: tokio::sync::OwnedMutexGuard<Pending>,
}
impl Drop for PriorityGuard<'_> {
    fn drop(&mut self) {
        if self.pending.source.is_some() || self.pending.user_lease.is_some() {
            return;
        }
        let mut sessions = self.dispatches.0.lock().expect("queue dispatch lock");
        if Arc::strong_count(&self.state) == 2
            && sessions
                .get(self.id)
                .is_some_and(|state| Arc::ptr_eq(state, &self.state))
        {
            sessions.remove(self.id);
        }
    }
}
impl SessionDispatch {
    fn notify(&self) {
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }
}

impl WorkerExecution {
    pub(crate) async fn lock_queue_priority<'a>(&'a self, id: &'a str) -> impl Drop + 'a {
        let state = self.session_dispatch(id);
        let pending = state.pending.clone().lock_owned().await;
        PriorityGuard {
            dispatches: &self.queue_dispatch,
            id,
            state,
            pending,
        }
    }

    fn session_dispatch(&self, id: &str) -> Arc<SessionDispatch> {
        self.queue_dispatch
            .0
            .lock()
            .expect("queue dispatch lock")
            .entry(id.to_owned())
            .or_default()
            .clone()
    }

    pub(crate) fn has_user_priority(&self, id: &str) -> TalosResult<bool> {
        Ok(self
            .message_queue
            .list(id)?
            .messages
            .iter()
            .any(|message| message.source == talos_types::QueuedMessageSource::User))
    }

    fn release_user_priority(&self, id: &str, pending: &mut Pending) -> TalosResult<()> {
        if pending.user_lease.is_some() && !self.has_user_priority(id)? {
            pending.user_lease = None;
            self.notify_session_idle(id);
        }
        Ok(())
    }

    pub(crate) fn forget_queue(&self, session: &str) -> TalosResult<()> {
        if let Some(policy) = self.automation.get() {
            policy.forget_session_dispatch(session);
        }
        self.message_queue.clear_session(session)?;
        self.queue_dispatch
            .0
            .lock()
            .expect("queue dispatch lock")
            .remove(session);
        Ok(())
    }

    pub(crate) async fn message_queue(
        &self,
        auth: &NodeAuth,
        context: AgentContext,
        coordinator: &str,
        command: QueueCommand,
        bind: QueueResourceBinder,
    ) -> TalosResult<QueueReply> {
        let id = context.session.session_id.clone();
        self.authorize_queue(auth, &context.session)?;
        let state = self.session_dispatch(&id);
        if let QueueCommand::Watch(seen) = &command {
            let mut changes = state.changed.subscribe();
            let _ =
                tokio::time::timeout(Duration::from_secs(5), changes.wait_for(|v| v != seen)).await;
        }
        let worker = self.clone();
        let peer = coordinator.to_owned();
        let auth = auth.clone();
        // Keep mutations and permit acknowledgement together on caller cancellation.
        tokio::spawn(async move {
            let reading = matches!(command, QueueCommand::List);
            let refresh = matches!(command, QueueCommand::RefreshBinding);
            let result: TalosResult<QueueReply> = async {
                let _refresh = if refresh {
                    Some(worker.automation_mutations.write().await)
                } else {
                    None
                };
                let mut pending = state.pending.lock().await;
                worker.authorize_queue(&auth, &context.session)?;
                if let Some((binding, _)) = &pending.source {
                    worker.check_session_binding(&auth, &context.session, binding)?;
                }
                if let Some(store) = &worker.execution_store {
                    if store.is_retired(&id).await? {
                        return Err(TalosError::new(
                            ErrorCode::SessionNotFound,
                            "The Session has been retired.",
                        ));
                    }
                }
                let before = worker.message_queue.list(&id)?.revision;
                let mut started = None;
                if !matches!(command, QueueCommand::List | QueueCommand::Watch(_)) {
                    let _ownership = worker.session_owner().pin(&id)?;
                    let _reservation = if refresh {
                        Some(
                            worker
                                .reserve_binding_update(&context.session, &peer)
                                .await?,
                        )
                    } else {
                        None
                    };
                    let binding = worker.bind_session(&auth, context.clone(), &peer)?;
                    if refresh {
                        worker.refresh_automation_context(&binding).await?;
                        if let Some(store) = &worker.execution_store {
                            if let Some(current) =
                                store.execution_state(&binding.context().session).await?
                            {
                                let mut policy = binding.context().clone();
                                policy.history_cursor = context
                                    .history_cursor
                                    .clone()
                                    .or(Some(current.history_cursor));
                                store.publish_delivery_policy(&policy).await?;
                                worker.notify_session_idle(&id);
                            }
                        }
                    }
                    pending.source = Some((binding, bind));
                    started = worker
                        .apply_queue(&auth, &id, &mut pending, command)
                        .await?;
                }
                worker.release_user_priority(&id, &mut pending)?;
                let queue = worker.message_queue.list(&id)?;
                if queue.messages.is_empty() {
                    pending.source = None;
                }
                if before != queue.revision {
                    state.notify();
                }
                let revision = *state.changed.borrow();
                let active = worker
                    .durable_state(&context.session)
                    .await?
                    .active_turn
                    .is_some()
                    || state.dispatching.load(std::sync::atomic::Ordering::Acquire) > 0;
                Ok(QueueReply {
                    queue,
                    started,
                    revision,
                    active,
                })
            }
            .await;
            let cleanup = match &result {
                Ok(reply) => {
                    reply.queue.messages.is_empty()
                        && (!reply.active || reading && reply.revision == 0)
                }
                Err(_) => worker
                    .message_queue
                    .list(&id)
                    .is_ok_and(|q| q.messages.is_empty()),
            };
            if cleanup {
                let mut sessions = worker.queue_dispatch.0.lock().expect("queue dispatch lock");
                if Arc::strong_count(&state) == 2
                    && sessions.get(&id).is_some_and(|s| Arc::ptr_eq(s, &state))
                {
                    sessions.remove(&id);
                }
            }
            result
        })
        .await
        .map_err(|e| TalosError::internal_with_source("Worker queue operation failed", e))?
    }

    async fn apply_queue(
        &self,
        auth: &NodeAuth,
        id: &str,
        pending: &mut Pending,
        command: QueueCommand,
    ) -> TalosResult<Option<StartTurnResponse>> {
        use QueueCommand::*;
        let queue = &self.message_queue;
        match command {
            Add(input) => {
                let binding = &pending.source.as_ref().expect("bound queue").0;
                let (input, guard) = self.prepare_queue_input(binding, input, None).await?;
                agent_protocol::validate_user_input(&input)?;
                let lease = self.session_owner().pin(id)?;
                self.with_queue_write(auth, || queue.add(id, input))?;
                pending.user_lease = Some(lease);
                drop(guard);
                match self.try_dispatch_next(auth, id, pending).await {
                    Ok(result) => return Ok(result),
                    Err(error) => {
                        tracing::warn!(session_id=id, %error,"queued message was retained after automatic dispatch failed")
                    }
                }
            }
            Update { message_id, input } => {
                let binding = &pending.source.as_ref().expect("bound queue").0;
                let (input, _guard) = self
                    .prepare_queue_input(binding, input, Some(&message_id))
                    .await?;
                agent_protocol::validate_user_input(&input)?;
                queue.update(id, &message_id, input)?;
            }
            Delete(message_id) => {
                queue.delete(id, &message_id)?;
            }
            Reorder { message_ids } => {
                queue.reorder(id, &message_ids)?;
            }
            Start { message_id } => {
                return self
                    .start_queued_message(auth, id, pending, message_id.as_deref())
                    .await
                    .map(Some)
            }
            Steer {
                message_id,
                turn_id,
                command,
            } => {
                let binding = &pending.source.as_ref().expect("bound queue").0;
                self.steer_queued_message(auth, binding, &message_id, &turn_id, command)
                    .await?;
            }
            RefreshBinding => {}
            List | Watch(_) => unreachable!(),
        }
        Ok(None)
    }

    pub(crate) fn advance_queue(
        &self,
        auth: NodeAuth,
        id: String,
        completed: Option<Arc<BoundSession>>,
    ) {
        let Some(state) = self
            .queue_dispatch
            .0
            .lock()
            .expect("queue dispatch lock")
            .get(&id)
            .cloned()
        else {
            return;
        };
        let worker = self.clone();
        state
            .dispatching
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        tokio::spawn(async move {
            let mut pending = state.pending.lock().await;
            if let Some((binding, _)) = &mut pending.source {
                // A manual Turn may have refreshed an override while the queue
                // was held. A newer edit or a replacement peer still wins.
                if let Some(latest) = completed.filter(|current| {
                    current.peer == binding.peer
                        && current.owner == binding.owner
                        && worker.current_queue_binding(current)
                }) {
                    *binding = latest;
                }
                if let Err(error) = worker.try_dispatch_next(&auth, &id, &mut pending).await {
                    talos_logging::report_error(&error);
                }
                if let Err(error) = worker.release_user_priority(&id, &mut pending) {
                    talos_logging::report_error(&error);
                }
                if worker
                    .message_queue
                    .list(&id)
                    .is_ok_and(|q| q.messages.is_empty())
                {
                    pending.source = None;
                }
            }
            state
                .dispatching
                .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
            state.notify();
        });
    }
}

impl WorkerExecution {
    pub(crate) fn notify_queue(&self, id: &str) {
        if let Some(state) = self
            .queue_dispatch
            .0
            .lock()
            .expect("queue dispatch lock")
            .get(id)
        {
            state.notify();
        }
    }

    async fn prepare_queue_input(
        &self,
        binding: &BoundSession,
        input: talos_types::AgentUserInput,
        own: Option<&str>,
    ) -> TalosResult<(
        talos_types::AgentUserInput,
        Option<tokio::sync::OwnedMutexGuard<()>>,
    )> {
        if talos_types::explicit_automation_mode(&input)?.is_none() {
            return Ok((input, None));
        }
        let policy = self.automation_service()?;
        let session = binding.context();
        let id = &session.session.session_id;
        let guard = policy.lock(id).await;
        policy.validate_user_input(id, &input, own).await?;
        Ok((
            policy.normalize_activation(session, input).await?,
            Some(guard),
        ))
    }

    pub(crate) async fn advance_local_queue(
        &self,
        auth: &NodeAuth,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
    ) -> TalosResult<()> {
        let session = binding.context();
        let id = &session.session.session_id;
        if self.message_queue.list(id)?.messages.is_empty()
            || self
                .durable_state(&session.session)
                .await?
                .active_turn
                .is_some()
        {
            return Ok(());
        }
        let state = self.session_dispatch(id);
        let mut pending = state.pending.lock().await;
        let queue = self.message_queue.list(id)?;
        let Some(talos_types::QueuedMessageSource::Loop {
            loop_id,
            occurrence_id,
        }) = queue.messages.first().map(|m| &m.source)
        else {
            pending.source = Some((binding.clone(), bind.clone()));
            let dispatched = self.try_dispatch_next(auth, id, &mut pending).await;
            if self.message_queue.list(id)?.messages.is_empty() {
                pending.source = None;
            }
            self.release_user_priority(id, &mut pending)?;
            dispatched?;
            state.notify();
            return Ok(());
        };
        let policy = self.automation_service()?;
        let object = talos_types::AutomationObjectRef::Loop {
            loop_id: loop_id.clone(),
        };
        if !policy.can_dispatch_automation(id, &object).await? {
            return Ok(());
        }
        let Some(reserved) = self
            .message_queue
            .reserve_front(id, Some(&queue.messages[0].source))?
        else {
            return Ok(());
        };
        // Skill lookup cannot block a User enqueue or a newer cancellation.
        drop(pending);
        let prepared = policy.prepare_loop(session, loop_id, occurrence_id).await;
        let mut pending = state.pending.lock().await;
        // A User message or a durable delivery may have arrived while the Skill loaded.
        // Release the occurrence without stopping this Loop or losing its identity.
        let ready: TalosResult<bool> = async {
            Ok(!self.has_user_priority(id)? && policy.can_dispatch_automation(id, &object).await?)
        }
        .await;
        if !matches!(ready, Ok(true)) {
            self.message_queue.release(reserved)?;
            state.notify();
            return ready.map(|_| ());
        }
        let result = match prepared {
            Ok(Some((input, origin))) => {
                self.submit_local_input(
                    auth,
                    binding,
                    bind,
                    input,
                    Some(origin),
                    Some(reserved.message_id()),
                )
                .await
            }
            Ok(None) => {
                self.message_queue.discard(reserved)?;
                if self.message_queue.list(id)?.messages.is_empty() {
                    pending.source = None;
                }
                state.notify();
                return Ok(());
            }
            Err(error) => Err(error),
        };
        self.message_queue.finish_dispatch(reserved, &result)?;
        if let Err(error) = result {
            if !agent_protocol::AgentAdmissionUnconfirmed::contains(&error) {
                policy.failed_loop_admission(loop_id, &error).await?;
            }
            state.notify();
            return Err(error);
        }
        if self.message_queue.list(id)?.messages.is_empty() {
            pending.source = None;
        }
        state.notify();
        Ok(())
    }
}
