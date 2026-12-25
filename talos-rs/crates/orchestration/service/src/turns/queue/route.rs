//! Resolve the authorized owner and project changes from its journal.
use crate::turns::TurnService;
use agent_protocol::{QueueCommand, QueueReply};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent_api::AgentTurnRef;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::MessageQueueChangedNotification;
use tokio::sync::broadcast;

#[derive(Clone)]
pub(crate) struct QueueRoute {
    changed: broadcast::Sender<MessageQueueChangedNotification>,
    watching: Arc<Mutex<HashMap<String, bool>>>,
    revisions: Arc<Mutex<HashMap<String, u64>>>,
}
impl QueueRoute {
    pub(in crate::turns) fn new() -> Self {
        Self {
            changed: broadcast::channel(128).0,
            watching: Default::default(),
            revisions: Default::default(),
        }
    }
    pub(crate) fn subscribe_changed(&self) -> broadcast::Receiver<MessageQueueChangedNotification> {
        self.changed.subscribe()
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
        self.queue_command_with_hook(session, command, None).await
    }

    pub(crate) async fn queue_command_with_hook(
        &self,
        session: &SessionRecord,
        command: QueueCommand,
        before_commit: Option<crate::turns::QueueBeforeCommit>,
    ) -> TalosResult<QueueReply> {
        let steer = matches!(command, QueueCommand::Steer { .. });
        let id = &session.id;
        let context = self
            .execution
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(id, ""), None)
            .await?;
        let scope = context.session.clone();
        let reply = self
            .execution
            .message_queue_command_with_hook(context, command, before_commit)
            .await?;
        self.message_queue.publish(id, reply.queue.revision);
        let observe = reply.started.is_some() || (reply.active && !reply.queue.messages.is_empty());
        if steer || observe {
            let delivery = self.execution.deliver_events(&scope).await;
            if observe {
                self.observe_execution(session, reply.revision);
            }
            // A delivery outage cannot undo acceptance or authorize a second enqueue.
            if steer {
                delivery.map_err(agent_protocol::AgentAdmissionUnconfirmed::wrap)?;
            } else if let Err(error) = delivery {
                talos_logging::report_error(&error);
            }
        }
        Ok(reply)
    }

    pub(crate) async fn refresh_settings_binding(
        &self,
        session: &SessionRecord,
    ) -> TalosResult<crate::turns::SettingsRefreshOutcome> {
        self.execution.ensure_active()?;
        if !self.execution.supports_binding_refresh() {
            return Ok(crate::turns::SettingsRefreshOutcome::Unsupported);
        }
        self.queue_command(session, QueueCommand::RefreshBinding)
            .await?;
        Ok(crate::turns::SettingsRefreshOutcome::Refreshed)
    }

    pub(crate) fn settle_delivered(&self, id: &str) {
        let service = self.clone();
        let id = id.to_owned();
        self.execution.spawn_delivery(async move {
            if let Err(error) = service.settle_pending_if_idle(&id).await {
                talos_logging::report_error(&error);
            }
        });
    }

    pub(crate) fn has_local_delivery(&self, id: &str) -> bool {
        self.execution.has_delivery_stream(id)
    }

    // An admission arriving during the last delivery must rearm the reader
    // before it releases the Session. The execution runtime alone chooses and starts work.
    pub(crate) fn observe_execution(&self, session: &SessionRecord, version: u64) {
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
                        service.retry_execution_delivery(&id, true).await;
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

    pub(in crate::turns) async fn observe_queued_successor(&self, id: &str) {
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
            self.observe_execution(&session, u64::MAX);
        }
    }

    async fn watch_queue(&self, session: &SessionRecord, mut revision: u64) -> TalosResult<()> {
        let id = &session.id;
        let context = self
            .execution
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(id, ""), None)
            .await?;
        let scope = context.session.clone();
        let mut idle_with_pending = false;
        loop {
            let reply = self
                .execution
                .message_queue_command(context.clone(), QueueCommand::Watch(revision))
                .await?;
            self.message_queue.publish(id, reply.queue.revision);
            revision = reply.revision;
            let delivered = self.execution.deliver_events(&scope).await;
            if let Err(error) = delivered {
                talos_logging::report_error(&error);
                self.retry_execution_delivery(id, true).await;
                return Ok(());
            }
            if !self.execution.has_delivery_stream(id) {
                self.recover_pending_settlements(id).await?;
            }
            if !reply.active && !reply.queue.messages.is_empty() && !idle_with_pending {
                idle_with_pending = true;
                continue;
            }
            if reply.waiting_for_input {
                return Ok(());
            }
            if !reply.active {
                if !self
                    .execution
                    .event_service
                    .pending_settlements(id)
                    .await?
                    .is_empty()
                {
                    self.retry_execution_delivery(id, false).await;
                }
                return Ok(());
            }
            idle_with_pending = false;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
    pub(crate) async fn steer_queued_message(
        &self,
        session: SessionRecord,
        message_id: &str,
        turn_id: &str,
        command: Option<agent_protocol::AgentCommandIdentity>,
    ) -> TalosResult<()> {
        self.queue_command(
            &session,
            QueueCommand::Steer {
                message_id: message_id.to_owned(),
                turn_id: turn_id.to_owned(),
                command,
            },
        )
        .await
        .map(|_| ())
    }
}

// Revisions belong to the current runtime process and may reset on restart.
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
