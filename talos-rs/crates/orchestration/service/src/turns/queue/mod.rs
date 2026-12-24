mod facade;
mod route;
mod service;

pub(crate) use route::QueueRoute;
pub(crate) use service::MessageQueueReservation;
pub use service::SessionMessageQueueService;

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

mod dispatch;
pub(crate) use dispatch::LocalInputSource;

use crate::sessions::bound::BoundSession;
use crate::turns::{AgentExecutionDriver, QueueResourceBinder};
use agent_protocol::{AgentContext, QueueCommand, QueueReply};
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
}

struct SessionDispatch {
    dispatching: std::sync::atomic::AtomicUsize,
    pending: tokio::sync::Mutex<Pending>,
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

impl AgentExecutionDriver {
    pub(crate) async fn message_queue_command(
        &self,
        mut context: AgentContext,
        command: QueueCommand,
    ) -> TalosResult<QueueReply> {
        let peer = self.require_peer_id()?;
        Self::validate_coordinator_id(&peer)?;
        context.session = self.validate_local_session(context.session, false)?;
        if self.management_targets.is_some() && !matches!(command, QueueCommand::RefreshBinding) {
            return Err(TalosError::authorization_denied());
        }
        let binder = self.default_binder();
        let bind: QueueResourceBinder = Arc::new(move |session, _| binder(session));
        #[cfg(any(test, feature = "test-support"))]
        let delivery = self
            .test_faults
            .as_ref()
            .and_then(|faults| faults.queue_delivery.as_ref())
            .filter(|_| matches!(command, QueueCommand::Start { .. }));
        #[cfg(any(test, feature = "test-support"))]
        if let Some(check) = delivery {
            check(/*committed*/ false)?;
        }
        let reply = self.message_queue(context, &peer, command, bind).await?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(check) = delivery {
            check(/*committed*/ true)?;
        }
        Ok(reply)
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
        context: AgentContext,
        coordinator: &str,
        command: QueueCommand,
        bind: QueueResourceBinder,
    ) -> TalosResult<QueueReply> {
        let id = context.session.session_id.clone();
        self.authorize_queue(&context.session)?;
        let state = {
            let mut sessions = self.queue_dispatch.0.lock().expect("queue dispatch lock");
            sessions.entry(id.clone()).or_default().clone()
        };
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
                    let _refresh = if refresh {
                        Some(engine.automation_mutations.write().await)
                    } else {
                        None
                    };
                    let mut pending = state.pending.lock().await;
                    engine.authorize_queue(&context.session)?;
                    if let Some((binding, _)) = &pending.source {
                        engine.check_session_binding(&context.session, binding)?;
                    }
                    if let Some(store) = &engine.execution_store {
                        if store.is_retired(&id).await? {
                            return Err(TalosError::new(
                                ErrorCode::SessionNotFound,
                                "The Session has been retired.",
                            ));
                        }
                    }
                    let before = engine.message_queue.list(&id)?.revision;
                    let mut started = None;
                    if !matches!(command, QueueCommand::List | QueueCommand::Watch(_)) {
                        let _ownership = engine
                            .session_owner_opt()
                            .map(|owner| owner.pin(&id))
                            .transpose()?;
                        let _reservation = if refresh {
                            Some(
                                engine
                                    .reserve_binding_update(&context.session, &peer)
                                    .await?,
                            )
                        } else {
                            None
                        };
                        let previous = engine.queue_binding(&id);
                        let binding = engine.bind_session(context.clone(), &peer)?;
                        let mut candidate = Pending {
                            source: Some((binding.clone(), bind)),
                        };
                        started = async {
                            if refresh {
                                engine
                                    .refresh_automation_context(
                                        &binding, /*idle_refresh*/ true,
                                    )
                                    .await?;
                            }
                            engine.apply_queue(&id, &mut candidate, command).await
                        }
                        .await
                        .inspect_err(|_| {
                            if let Some(previous) = &previous {
                                engine.restore_queue_binding(&binding, previous);
                            }
                        })?;
                        *pending = candidate;
                    }
                    let queue = engine.message_queue.list(&id)?;
                    if queue.messages.is_empty() {
                        pending.source = None;
                    }
                    if before != queue.revision {
                        state.notify();
                    }
                    let revision = *state.changed.borrow();
                    let active = engine
                        .durable_state(&context.session)
                        .await?
                        .active_turn
                        .is_some()
                        || state.dispatching.load(std::sync::atomic::Ordering::Acquire) > 0;
                    let waiting_for_input =
                        match &engine.execution_store {
                            Some(store) if active => store
                                .active_turn_state(&id)
                                .await?
                                .is_some_and(|(_, state)| {
                                    state == talos_agent_api::ActiveTurnState::WaitingForInput
                                }),
                            _ => false,
                        };
                    Ok(QueueReply {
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
                        .message_queue
                        .list(&id)
                        .is_ok_and(|q| q.messages.is_empty()),
                };
                if cleanup {
                    let mut sessions = engine.queue_dispatch.0.lock().expect("queue dispatch lock");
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
    ) -> TalosResult<Option<StartTurnResponse>> {
        use QueueCommand::*;
        let queue = &self.message_queue;
        match command {
            Add(input) => {
                let binding = &pending.source.as_ref().expect("bound queue").0;
                let (input, guard) = self.prepare_queue_input(binding, input, None).await?;
                agent_protocol::validate_user_input(&input)?;
                self.with_queue_write(|| queue.add(id, input))?;
                drop(guard);
                match self.try_dispatch_next(id, pending).await {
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
                    .start_queued_message(id, pending, message_id.as_deref())
                    .await
                    .map(Some)
            }
            Steer {
                message_id,
                turn_id,
                command,
            } => {
                let binding = &pending.source.as_ref().expect("bound queue").0;
                self.steer_queued_message(binding, &message_id, &turn_id, command)
                    .await?;
            }
            RefreshBinding => {}
            List | Watch(_) => unreachable!(),
        }
        Ok(None)
    }

    pub(crate) fn advance_queue(&self, id: String, completed: Option<Arc<BoundSession>>) {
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
                        && engine.current_queue_binding(current)
                }) {
                    *binding = latest;
                }
                if let Err(error) = engine.try_dispatch_next(&id, &mut pending).await {
                    talos_logging::report_error(&error);
                }
                if engine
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

impl AgentExecutionDriver {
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
        let state = self
            .queue_dispatch
            .0
            .lock()
            .expect("queue dispatch lock")
            .entry(id.clone())
            .or_default()
            .clone();
        let mut pending = state.pending.lock().await;
        let queue = self.message_queue.list(id)?;
        let Some(talos_types::QueuedMessageSource::Loop {
            loop_id,
            occurrence_id,
        }) = queue.messages.first().map(|m| &m.source)
        else {
            pending.source = Some((binding.clone(), bind.clone()));
            let dispatched = self.try_dispatch_next(id, &mut pending).await;
            if self.message_queue.list(id)?.messages.is_empty() {
                pending.source = None;
            }
            dispatched?;
            state.notify();
            return Ok(());
        };
        let policy = self.automation_service()?;
        if !policy
            .can_dispatch_automation(
                id,
                &talos_types::AutomationObjectRef::Loop {
                    loop_id: loop_id.clone(),
                },
            )
            .await?
        {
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
        let result = match prepared {
            Ok(Some((input, origin))) => {
                self.submit_local_input(
                    binding,
                    bind,
                    input,
                    Some(origin),
                    LocalInputSource::Queue(Some(reserved.message_id())),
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
