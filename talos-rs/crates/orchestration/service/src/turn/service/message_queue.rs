//! Resolve the authorized owner and project changes from its journal.
use super::*;
use agent_protocol::{QueueCommand, QueueReply};
use std::collections::HashMap;
use std::sync::Mutex;
use talos_types::MessageQueueChangedNotification;
use tokio::sync::broadcast;

#[derive(Clone)]
pub(crate) struct QueueRoute {
    execution: AgentExecutionDriver,
    changed: broadcast::Sender<MessageQueueChangedNotification>,
    watching: Arc<Mutex<HashMap<String, bool>>>,
    revisions: Arc<Mutex<HashMap<String, u64>>>,
}
impl QueueRoute {
    pub(super) fn new(execution: AgentExecutionDriver) -> Self {
        Self {
            execution,
            changed: broadcast::channel(128).0,
            watching: Default::default(),
            revisions: Default::default(),
        }
    }
    pub(crate) fn subscribe_changed(&self) -> broadcast::Receiver<MessageQueueChangedNotification> {
        self.changed.subscribe()
    }
    async fn call(
        &self,
        session: &SessionRecord,
        command: QueueCommand,
    ) -> TalosResult<QueueReply> {
        let id = &session.id;
        let context = self
            .execution
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(id, ""), None)
            .await?;
        let harness = self
            .execution
            .coordinator
            .session_harness(&context.session)
            .await?;
        let reply = harness.message_queue(context, command).await?;
        self.publish(id, reply.queue.revision);
        Ok(reply)
    }
    fn publish(&self, id: &str, revision: u64) {
        let mut revisions = self.revisions.lock().expect("queue projection");
        if changed_revision(&mut revisions, id, revision) {
            let _ = self.changed.send(MessageQueueChangedNotification {
                session_id: id.to_owned(),
                revision,
            });
        }
    }
}
impl TurnService {
    pub(crate) async fn queue_command(
        &self,
        session: &SessionRecord,
        command: QueueCommand,
    ) -> TalosResult<QueueReply> {
        if !matches!(command, QueueCommand::List | QueueCommand::Watch(_)) {
            self.import_before_admission(session).await?;
        }
        let reply = self.message_queue.call(session, command).await?;
        if reply.started.is_some() || (reply.active && !reply.queue.messages.is_empty()) {
            let scope = self
                .execution
                .sessions
                .build_agent_session_context(session)
                .await?;
            if let Err(error) = self.execution.project_worker(&scope).await {
                // A projection outage cannot undo acceptance or authorize a second enqueue.
                talos_logging::report_error(&error);
            }
            self.observe_worker(session, reply.revision);
        }
        Ok(reply)
    }

    pub(crate) fn settle_projected(&self, id: &str) {
        let service = self.clone();
        let id = id.to_owned();
        self.execution.spawn_delivery(async move {
            if let Err(error) = service.settle_pending_if_idle(&id).await {
                talos_logging::report_error(&error);
            }
        });
    }

    pub(crate) fn has_local_delivery(&self, id: &str) -> bool {
        self.execution.has_live_execution(id)
    }

    // An admission arriving during the last projection must rearm the reader
    // before it releases the Session. The Worker alone chooses and starts work.
    pub(crate) fn observe_worker(&self, session: &SessionRecord, version: u64) {
        let id = session.id.clone();
        {
            let mut watching = self.message_queue.watching.lock().expect("queue watches");
            if let Some(rearm) = watching.get_mut(&id) {
                *rearm = true;
                return;
            }
            watching.insert(id.clone(), false);
        }
        let service = self.clone();
        let session = session.clone();
        self.execution.spawn_delivery(async move {
            let mut revision = version;
            loop {
                if let Err(error) = service.watch_queue(&session, revision).await {
                    talos_logging::report_error(&error);
                    if error.is_code(talos_error::ErrorCode::ServiceUnavailable)
                        || error.is_code(talos_error::ErrorCode::Timeout)
                    {
                        service.retry_worker_delivery(&id, true).await;
                    }
                }
                let mut watching = service
                    .message_queue
                    .watching
                    .lock()
                    .expect("queue watches");
                if watching.get(&id) != Some(&true) {
                    watching.remove(&id);
                    break;
                }
                watching.insert(id.clone(), false);
                revision = u64::MAX;
            }
        });
    }

    pub(super) async fn observe_queued_successor(&self, id: &str) {
        if !self
            .message_queue
            .revisions
            .lock()
            .expect("queue revisions")
            .contains_key(id)
        {
            return;
        }
        if let Ok(Some(session)) = self.execution.sessions.load_record(id).await {
            self.observe_worker(&session, u64::MAX);
        }
    }

    async fn watch_queue(&self, session: &SessionRecord, mut revision: u64) -> TalosResult<()> {
        let stop = self.execution.observation_stop(&session.execution_node_id);
        let id = &session.id;
        let context = self
            .execution
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(id, ""), None)
            .await?;
        let scope = context.session.clone();
        let harness = self.execution.coordinator.session_harness(&scope).await?;
        let mut idle_with_pending = false;
        loop {
            let reply = tokio::select! {
                _=stop.cancelled()=>return Ok(()),
                result=harness.message_queue(context.clone(), QueueCommand::Watch(revision))=>result?,
            };
            self.message_queue.publish(id, reply.queue.revision);
            revision = reply.revision;
            let projected = self.execution.project_worker(&scope).await;
            if let Err(error) = projected {
                talos_logging::report_error(&error);
                self.retry_worker_delivery(id, true).await;
                return Ok(());
            }
            if !self.execution.has_live_execution(id) {
                self.recover_worker_settlements(id).await?;
            }
            if !reply.active && !reply.queue.messages.is_empty() && !idle_with_pending {
                idle_with_pending = true;
                continue;
            }
            if reply.active
                && self.canonical_active_turn(id).await?.is_some_and(|turn| {
                    turn.state == talos_agent_api::ActiveTurnState::WaitingForInput
                })
            {
                return Ok(());
            }
            if !reply.active {
                if !self
                    .execution
                    .execution_store
                    .pending_worker_settlements(id)
                    .await?
                    .is_empty()
                {
                    self.retry_worker_delivery(id, false).await;
                }
                return Ok(());
            }
            idle_with_pending = false;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
    pub(crate) async fn start_queued_message(
        &self,
        session: SessionRecord,
        message_id: Option<&str>,
    ) -> TalosResult<StartTurnResponse> {
        self.queue_command(
            &session,
            QueueCommand::Start {
                message_id: message_id.map(str::to_owned),
            },
        )
        .await?
        .started
        .ok_or_else(|| TalosError::internal("Missing queue admission receipt"))
    }
    pub(crate) async fn steer_queued_message(
        &self,
        session: SessionRecord,
        message_id: &str,
        turn_id: &str,
        command: Option<CommandLease>,
    ) -> TalosResult<()> {
        self.queue_command(
            &session,
            QueueCommand::Steer {
                message_id: message_id.to_owned(),
                turn_id: turn_id.to_owned(),
                command: command
                    .as_ref()
                    .map(super::super::agent_execution::command_identity),
            },
        )
        .await?;
        let scope = self
            .execution
            .sessions
            .build_agent_session_context(&session)
            .await?;
        self.execution.project_worker(&scope).await
    }
}

// Revisions belong to the current Worker process and may reset on restart.
fn changed_revision(revisions: &mut HashMap<String, u64>, id: &str, revision: u64) -> bool {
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
