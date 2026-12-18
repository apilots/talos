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
    source: Option<(Arc<BoundSession>, QueueResourceBinder)>,
    loops: HashMap<String, AutomationTurnOrigin>,
    explicit: HashMap<String, String>,
}

struct SessionDispatch {
    pending: tokio::sync::Mutex<Pending>,
    changed: watch::Sender<u64>,
}
impl Default for SessionDispatch {
    fn default() -> Self {
        Self {
            pending: Default::default(),
            changed: watch::channel(0).0,
        }
    }
}
impl SessionDispatch {
    fn notify(&self) {
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }
}

impl WorkerExecution {
    pub(crate) fn forget_queue(&self, session: &str) -> TalosResult<()> {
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
        let state = {
            let mut sessions = self.queue_dispatch.0.lock().expect("queue dispatch lock");
            sessions.entry(id.clone()).or_default().clone()
        };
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
            let reading = matches!(command, QueueCommand::List);
            if !matches!(command, QueueCommand::List | QueueCommand::Watch(_)) {
                let binding = worker.bind_session(&auth, context.clone(), &peer)?;
                let _ownership = worker.session_owner().pin(&id)?;
                pending.source = Some((binding, bind));
                started = worker
                    .apply_queue(&auth, &id, &mut pending, command)
                    .await?;
            }
            let queue = worker.message_queue.list(&id)?;
            if queue.messages.is_empty() {
                pending.source = None;
            }
            if before != queue.revision {
                state.notify();
            }
            let reserved = queue
                .messages
                .iter()
                .filter_map(|m| match worker.message_queue.is_reserved(&m.id, &id) {
                    Ok(true) => Some(Ok(m.id.clone())),
                    Ok(false) => None,
                    Err(e) => Some(Err(e)),
                })
                .collect::<TalosResult<Vec<_>>>()?;
            let revision = *state.changed.borrow();
            let active = worker
                .durable_state(&context.session)
                .await?
                .active_turn
                .is_some();
            if queue.messages.is_empty() && (!active || reading && *state.changed.borrow() == 0) {
                let mut sessions = worker.queue_dispatch.0.lock().expect("queue dispatch lock");
                if Arc::strong_count(&state) == 2
                    && sessions.get(&id).is_some_and(|s| Arc::ptr_eq(s, &state))
                {
                    sessions.remove(&id);
                }
            }
            Ok(QueueReply {
                queue,
                started,
                reserved,
                revision,
                active,
            })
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
                agent_protocol::validate_user_input(&input)?;
                self.with_queue_write(auth, || queue.add(id, input))?;
                match self.try_dispatch_next(auth, id, pending).await {
                    Ok(result) => return Ok(result),
                    Err(error) => {
                        tracing::warn!(session_id=id, %error,"queued message was retained after automatic dispatch failed")
                    }
                }
            }
            Update { message_id, input } => {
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
            AddLoop { input, origin } => {
                let AutomationTurnOrigin::Loop {
                    loop_id,
                    occurrence_id,
                    ..
                } = &origin
                else {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Only Loop occurrences may enter the automatic queue.",
                    ));
                };
                let snapshot = self.with_queue_write(auth, || {
                    queue.add_loop(id, input, loop_id.clone(), occurrence_id.clone())
                })?;
                if snapshot.messages.iter().any(|m|matches!(&m.source,talos_types::QueuedMessageSource::Loop{occurrence_id:queued,..} if queued==occurrence_id)){
                    pending.loops.insert(loop_id.clone(),origin);
                }
            }
            RemoveLoop(loop_id) => {
                queue.remove_loop(id, &loop_id)?;
                pending.loops.remove(&loop_id);
            }
            ExplicitLoop {
                loop_id,
                cancelled_turn_id,
            } => {
                pending.explicit.insert(loop_id, cancelled_turn_id);
                return self.try_dispatch_next(auth, id, pending).await;
            }
            Dispatch => return self.try_dispatch_next(auth, id, pending).await,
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
                if worker
                    .message_queue
                    .list(&id)
                    .is_ok_and(|q| q.messages.is_empty())
                {
                    pending.source = None;
                }
            }
            state.notify();
        });
    }
}
