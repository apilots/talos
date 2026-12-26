mod facade;
mod route;
mod service;

pub(crate) use service::MessageQueueReservation;
pub use service::SessionMessageQueueService;

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

mod dispatch;
pub(crate) use dispatch::LocalInputSource;

use crate::turns::{BoundSession, ExecutionCore, QueueResourceBinder, TurnService};
use agent_protocol::{AgentContext, QueueCommand, QueueReply};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AutomationTurnOrigin, MessageQueueChangedNotification, StartTurnResponse};
use tokio::sync::{broadcast, watch};

/// Owns process-local message queue state, dispatch locks, and change notifications.
#[derive(Clone)]
pub(crate) struct TurnQueue {
    pub(crate) messages: SessionMessageQueueService,
    dispatches: Arc<Mutex<HashMap<String, Arc<SessionDispatch>>>>,
    changed: broadcast::Sender<MessageQueueChangedNotification>,
    watching: Arc<Mutex<HashMap<String, bool>>>,
    revisions: Arc<Mutex<HashMap<String, u64>>>,
}

impl TurnQueue {
    pub(crate) fn new(messages: SessionMessageQueueService) -> Self {
        Self {
            messages,
            dispatches: Default::default(),
            changed: broadcast::channel(128).0,
            watching: Default::default(),
            revisions: Default::default(),
        }
    }

    pub(super) fn publish(&self, id: &str, revision: u64) {
        let mut revisions = self.revisions.lock().expect("queue projection");
        if changed_revision(&mut revisions, id, revision) {
            let _ = self.changed.send(MessageQueueChangedNotification {
                session_id: id.to_owned(),
                revision,
            });
        }
    }

    pub(crate) fn notify(&self, id: &str) {
        if let Some(state) = self.dispatches.lock().expect("queue dispatch lock").get(id) {
            state.notify();
        }
    }

    pub(crate) fn forget(&self, session: &str) -> TalosResult<()> {
        self.messages.clear_session(session)?;
        self.publish(session, 0);
        self.dispatches
            .lock()
            .expect("queue dispatch lock")
            .remove(session);
        Ok(())
    }

    pub(crate) async fn lock_dispatch(&self, session_id: &str) -> QueueDispatchLock {
        let state = self.dispatch_state(session_id);
        let pending = state.pending.clone().lock_owned().await;
        QueueDispatchLock { state, pending }
    }

    fn dispatch_state(&self, session_id: &str) -> Arc<SessionDispatch> {
        self.dispatches
            .lock()
            .expect("queue dispatch lock")
            .entry(session_id.to_owned())
            .or_default()
            .clone()
    }

    pub(super) fn try_rearm_watch(&self, id: &str) -> bool {
        let mut watching = self.watching.lock().expect("queue watches");
        if let Some(rearm) = watching.get_mut(id) {
            *rearm = true;
            return true;
        }
        watching.insert(id.to_owned(), false);
        false
    }

    pub(super) fn consume_watch_rearm(&self, id: &str) -> bool {
        let mut watching = self.watching.lock().expect("queue watches");
        if watching.get(id) == Some(&true) {
            watching.insert(id.to_owned(), false);
            true
        } else {
            watching.remove(id);
            false
        }
    }

    pub(super) fn has_revision(&self, id: &str) -> bool {
        self.revisions
            .lock()
            .expect("queue revisions")
            .contains_key(id)
    }
}

#[derive(Default)]
pub(crate) struct Pending {
    source: Option<(Arc<BoundSession>, QueueResourceBinder)>,
}

pub(crate) struct QueueDispatchLock {
    state: Arc<SessionDispatch>,
    pending: tokio::sync::OwnedMutexGuard<Pending>,
}

impl QueueDispatchLock {
    pub(crate) fn clear_source_if_empty(&mut self, empty: bool) {
        if empty {
            self.pending.source = None;
        }
    }

    pub(crate) fn notify(&self) {
        self.state.notify();
    }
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
impl SessionDispatch {
    fn notify(&self) {
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }
}

impl TurnService {
    pub(crate) fn subscribe_queue_changes(
        &self,
    ) -> broadcast::Receiver<MessageQueueChangedNotification> {
        self.queue.changed.subscribe()
    }

    pub(crate) async fn message_queue_command(
        &self,
        context: AgentContext,
        command: QueueCommand,
    ) -> TalosResult<QueueReply> {
        self.message_queue_command_with_hook(context, command, None)
            .await
    }

    pub(crate) async fn message_queue_command_with_hook(
        &self,
        mut context: AgentContext,
        command: QueueCommand,
        before_commit: Option<crate::turns::TurnBeforeCommit>,
    ) -> TalosResult<QueueReply> {
        let peer = self.core.require_peer_id()?;
        ExecutionCore::validate_coordinator_id(&peer)?;
        context.session = self.core.validate_local_session(context.session, false)?;
        if self.core.is_management_only() && !matches!(command, QueueCommand::RefreshBinding) {
            return Err(TalosError::authorization_denied());
        }
        let binder = self.core.default_binder();
        let bind: QueueResourceBinder = Arc::new(move |session, _| binder(session));
        #[cfg(any(test, feature = "test-support"))]
        let delivery = self
            .core
            .test_faults
            .as_ref()
            .and_then(|faults| faults.queue_delivery.as_ref())
            .filter(|_| matches!(command, QueueCommand::Start { .. }));
        #[cfg(any(test, feature = "test-support"))]
        if let Some(check) = delivery {
            check(/*committed*/ false)?;
        }
        let reply = self
            .message_queue_with_hook(context, &peer, command, bind, before_commit)
            .await?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(check) = delivery {
            check(/*committed*/ true)?;
        }
        Ok(reply)
    }

    pub(crate) async fn message_queue_with_hook(
        &self,
        context: AgentContext,
        coordinator: &str,
        command: QueueCommand,
        bind: QueueResourceBinder,
        before_commit: Option<crate::turns::TurnBeforeCommit>,
    ) -> TalosResult<QueueReply> {
        let id = context.session.session_id.clone();
        self.core.authorize_queue(&context.session)?;
        let state = self.queue.dispatch_state(&id);
        if let QueueCommand::Watch(seen) = &command {
            let mut changes = state.changed.subscribe();
            let _ =
                tokio::time::timeout(Duration::from_secs(5), changes.wait_for(|v| v != seen)).await;
        }
        let engine = self.clone();
        let peer = coordinator.to_owned();
        let maintenance_token = crate::turns::session_gate::current_maintenance_token();
        // Keep mutations and permit acknowledgement together on caller cancellation.
        tokio::spawn(crate::turns::session_gate::with_optional_maintenance_token(
            maintenance_token,
            async move {
                let reading = matches!(command, QueueCommand::List);
                let refresh = matches!(command, QueueCommand::RefreshBinding);
                let result: TalosResult<QueueReply> = async {
                    let mut pending = state.pending.lock().await;
                    engine.core.authorize_queue(&context.session)?;
                    if let Some((binding, _)) = &pending.source {
                        engine
                            .core
                            .check_session_binding(&context.session, binding)?;
                    }
                    if let Some(store) = &engine.core.execution_store {
                        if store.is_retired(&id).await? {
                            return Err(TalosError::new(
                                ErrorCode::SessionNotFound,
                                "The Session has been retired.",
                            ));
                        }
                    }
                    let before = engine.queue.messages.list(&id)?.revision;
                    let mut started = None;
                    let mut added_message_id = None;
                    if !matches!(command, QueueCommand::List | QueueCommand::Watch(_)) {
                        let _ownership = engine.core.pin_session(&id)?;
                        let _reservation = if refresh {
                            Some(
                                engine
                                    .core
                                    .reserve_binding_update(&context.session, &peer)
                                    .await?,
                            )
                        } else {
                            None
                        };
                        let previous = engine.core.queue_binding(&id);
                        let binding = engine.core.bind_session(context.clone(), &peer)?;
                        let mut candidate = Pending {
                            source: Some((binding.clone(), bind)),
                        };
                        started = engine
                            .apply_queue(
                                &id,
                                &mut candidate,
                                command,
                                before_commit,
                                &mut added_message_id,
                            )
                            .await
                            .inspect_err(|_| {
                                if let Some(previous) = &previous {
                                    engine.core.restore_queue_binding(&binding, previous);
                                }
                            })?;
                        *pending = candidate;
                    }
                    let queue = engine.queue.messages.list(&id)?;
                    if queue.messages.is_empty() {
                        pending.source = None;
                    }
                    if before != queue.revision {
                        state.notify();
                    }
                    let revision = *state.changed.borrow();
                    let active = if reading {
                        engine
                            .sessions
                            .read_session_execution_state(context.session.clone())
                            .await?
                            .is_some_and(|state| state.active_turn.is_some())
                    } else {
                        engine
                            .core
                            .durable_state(&context.session)
                            .await?
                            .active_turn
                            .is_some()
                    } || state.dispatching.load(std::sync::atomic::Ordering::Acquire)
                        > 0;
                    let waiting_for_input =
                        match &engine.core.execution_store {
                            Some(store) if active => store
                                .active_turn_state(&id)
                                .await?
                                .is_some_and(|(_, state)| {
                                    state == talos_agent_api::ActiveTurnState::WaitingForInput
                                }),
                            _ => false,
                        };
                    Ok(QueueReply {
                        added_message_id,
                        waiting_for_input,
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
                    Err(_) => engine
                        .queue
                        .messages
                        .list(&id)
                        .is_ok_and(|q| q.messages.is_empty()),
                };
                if cleanup {
                    let mut sessions = engine.queue.dispatches.lock().expect("queue dispatch lock");
                    if Arc::strong_count(&state) == 2
                        && sessions.get(&id).is_some_and(|s| Arc::ptr_eq(s, &state))
                    {
                        sessions.remove(&id);
                    }
                }
                result
            },
        ))
        .await
        .map_err(|e| TalosError::internal_with_source("Execution queue operation failed", e))?
    }

    async fn apply_queue(
        &self,
        id: &str,
        pending: &mut Pending,
        command: QueueCommand,
        before_commit: Option<crate::turns::TurnBeforeCommit>,
        added_message_id: &mut Option<String>,
    ) -> TalosResult<Option<StartTurnResponse>> {
        use QueueCommand::*;
        let binding = &pending.source.as_ref().expect("bound queue").0;
        let queue = &self.queue.messages;
        match command {
            Add(input) => {
                let _guard = match before_commit {
                    Some(check) => Some(check(binding.context(), &binding.peer).await?),
                    None => None,
                };
                agent_protocol::validate_user_input(&input)?;
                let (_, added) = self
                    .core
                    .with_queue_write(|| queue.add_with_receipt(id, input))?;
                *added_message_id = Some(added);
                drop(_guard);
                match self.try_dispatch_next(id, pending).await {
                    Ok(result) => return Ok(result),
                    Err(error) => {
                        tracing::warn!(session_id=id, %error,"queued message was retained after automatic dispatch failed")
                    }
                }
            }
            Update { message_id, input } => {
                let _guard = match before_commit {
                    Some(check) => Some(check(binding.context(), &binding.peer).await?),
                    None => None,
                };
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
                    .start_queued_message(id, pending, message_id.as_deref())
                    .await
                    .map(Some)
            }
            Steer {
                message_id,
                turn_id,
                command,
            } => {
                self.steer_queued_entry(binding, &message_id, &turn_id, command)
                    .await?;
            }
            RefreshBinding => {
                if let Some(check) = before_commit {
                    let _guard = check(binding.context(), &binding.peer).await?;
                }
            }
            List | Watch(_) => unreachable!(),
        }
        Ok(None)
    }

    pub(crate) fn advance_queue(&self, id: String, completed: Option<Arc<BoundSession>>) {
        let Some(state) = self
            .queue
            .dispatches
            .lock()
            .expect("queue dispatch lock")
            .get(&id)
            .cloned()
        else {
            return;
        };
        let engine = self.clone();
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
                        && engine.core.current_queue_binding(current)
                }) {
                    *binding = latest;
                }
                if let Err(error) = engine.try_dispatch_next(&id, &mut pending).await {
                    talos_logging::report_error(&error);
                }
                if engine
                    .queue
                    .messages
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

    pub(crate) async fn dispatch_user_queue_if_head(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
    ) -> TalosResult<bool> {
        let session = binding.context();
        let id = &session.session.session_id;
        if self.queue.messages.list(id)?.messages.is_empty()
            || self
                .core
                .durable_state(&session.session)
                .await?
                .active_turn
                .is_some()
        {
            return Ok(true);
        }
        let state = self.queue.dispatch_state(id);
        let mut pending = state.pending.lock().await;
        let queue = self.queue.messages.list(id)?;
        if matches!(
            queue.messages.first().map(|m| &m.source),
            Some(talos_types::QueuedMessageSource::Loop { .. })
        ) {
            return Ok(false);
        }
        pending.source = Some((binding.clone(), bind.clone()));
        let dispatched = self.try_dispatch_next(id, &mut pending).await;
        if self.queue.messages.list(id)?.messages.is_empty() {
            pending.source = None;
        }
        dispatched?;
        state.notify();
        Ok(true)
    }
}

// Revisions belong to the current runtime process and may reset on restart.
pub(super) fn changed_revision(
    revisions: &mut HashMap<String, u64>,
    id: &str,
    revision: u64,
) -> bool {
    let previous = if revision == 0 {
        revisions.remove(id)
    } else {
        revisions.insert(id.to_owned(), revision)
    };
    previous.unwrap_or_default() != revision
}

#[test]
fn queue_revision_restart_does_not_hide_lower_revisions() {
    let mut revisions = HashMap::new();
    assert!(changed_revision(&mut revisions, "s", 20));
    assert!(changed_revision(&mut revisions, "s", 1));
    assert!(!changed_revision(&mut revisions, "s", 1));
    assert!(changed_revision(&mut revisions, "s", 0));
    assert!(revisions.is_empty());
}
