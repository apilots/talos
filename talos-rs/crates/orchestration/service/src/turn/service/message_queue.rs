//! Resolve the authorized owner and project changes from its journal.
use super::*;
use agent_protocol::{QueueCommand, QueueReply};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use talos_types::MessageQueueChangedNotification;
use tokio::sync::broadcast;

#[derive(Clone)]
pub(crate) struct QueueRoute {
    execution: AgentExecutionDriver,
    changed: broadcast::Sender<MessageQueueChangedNotification>,
    watching: Arc<Mutex<HashSet<String>>>,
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
    pub(crate) async fn request(&self, id: &str, command: QueueCommand) -> TalosResult<QueueReply> {
        let session = self
            .execution
            .sessions
            .load_record(id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::SessionNotFound,
                    "Session is unavailable.",
                )
            })?;
        self.call(&session, command).await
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
        if revision == 0 {
            revisions.remove(id);
            return;
        }
        let previous = revisions.entry(id.to_owned()).or_default();
        if revision > *previous {
            *previous = revision;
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
        let id = session.id.clone();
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
            if self
                .message_queue
                .watching
                .lock()
                .expect("queue watches")
                .insert(id.clone())
            {
                let service = self.clone();
                let version = reply.revision;
                self.execution.spawn_delivery(async move {
                    let result = service.watch_queue(&scope, version).await;
                    service
                        .message_queue
                        .watching
                        .lock()
                        .expect("queue watches")
                        .remove(&id);
                    if let Err(error) = result {
                        talos_logging::report_error(&error);
                    }
                });
            }
        }
        Ok(reply)
    }
    async fn watch_queue(
        &self,
        scope: &agent_protocol::AgentSessionContext,
        mut revision: u64,
    ) -> TalosResult<()> {
        let stop = self.execution.delivery_stop();
        let id = &scope.session_id;
        loop {
            let reply = tokio::select! {
                _=stop.cancelled()=>return Ok(()),
                result=self.message_queue.request(id, QueueCommand::Watch(revision))=>result?,
            };
            revision = reply.revision;
            let projected = self.execution.project_worker(scope).await;
            if let Err(error) = projected {
                talos_logging::report_error(&error);
                self.retry_worker_delivery(id, true).await;
                return Ok(());
            }
            if !self.execution.has_live_execution(id) {
                self.recover_worker_settlements(id).await?;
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
