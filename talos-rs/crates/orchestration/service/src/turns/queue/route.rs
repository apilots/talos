//! Resolve the authorized owner and project changes from its journal.
use crate::turns::TurnService;
use agent_protocol::{QueueCommand, QueueReply};
use std::time::Duration;
use talos_agent_api::AgentTurnRef;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;

impl TurnService {
    pub(crate) fn subscribe_queue_changes(
        &self,
    ) -> tokio::sync::broadcast::Receiver<talos_types::MessageQueueChangedNotification> {
        self.queue.subscribe()
    }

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
        before_commit: Option<crate::turns::TurnBeforeCommit>,
    ) -> TalosResult<QueueReply> {
        let listing = matches!(command, QueueCommand::List);
        let steer = matches!(command, QueueCommand::Steer { .. });
        let id = &session.id;
        let mut context = self
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(id, ""), None)
            .await?;
        // Queue edits and manual starts bind a fresh snapshot for subsequent dispatch.
        if !matches!(command, QueueCommand::List | QueueCommand::Watch(_)) {
            if let talos_types::SessionTreeIdentity::Side {
                tree_root_session_id,
                generation,
                progress,
                ..
            } = &mut context.tree_identity
            {
                let root = agent_protocol::AgentSessionContext {
                    session_id: tree_root_session_id.clone(),
                    ..context.session.clone()
                };
                *progress = self.side_progress(&root, *generation).await?.1;
            }
        }
        let scope = context.session.clone();
        let reply = self
            .execution()
            .message_queue_command_with_hook(context, command, before_commit)
            .await?;
        if listing {
            return Ok(reply);
        }
        self.queue.publish(id, reply.queue.revision);
        let observe = reply.started.is_some() || (reply.active && !reply.queue.messages.is_empty());
        if steer || observe {
            let delivery = self.deliver_events(&scope).await;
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
        self.core.ensure_active()?;
        if !self.core.supports_binding_refresh() {
            return Ok(crate::turns::SettingsRefreshOutcome::Unsupported);
        }
        self.queue_command(session, QueueCommand::RefreshBinding)
            .await?;
        Ok(crate::turns::SettingsRefreshOutcome::Refreshed)
    }

    #[cfg(test)]
    pub(crate) fn has_local_delivery(&self, id: &str) -> bool {
        self.delivery.has_stream(id)
    }

    // An admission arriving during the last delivery must rearm the reader
    // before it releases the Session. The execution runtime alone chooses and starts work.
    pub(crate) fn observe_execution(&self, session: &SessionRecord, version: u64) {
        let id = session.id.clone();
        if self.queue.try_rearm_watch(&id) {
            return;
        }
        let service = self.clone();
        let session = session.clone();
        self.delivery.spawn(async move {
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
                if !service.queue.consume_watch_rearm(&id) {
                    break;
                }
                revision = u64::MAX;
            }
        });
    }

    pub(in crate::turns) async fn observe_queued_successor(&self, id: &str) {
        if !self.queue.has_revision(id) {
            return;
        }
        if let Ok(Some(session)) = self.sessions.load_record(id).await {
            self.observe_execution(&session, u64::MAX);
        }
    }

    async fn watch_queue(&self, session: &SessionRecord, mut revision: u64) -> TalosResult<()> {
        let id = &session.id;
        let context = self
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(id, ""), None)
            .await?;
        let scope = context.session.clone();
        let mut idle_with_pending = false;
        loop {
            let reply = self
                .execution()
                .message_queue_command(context.clone(), QueueCommand::Watch(revision))
                .await?;
            self.queue.publish(id, reply.queue.revision);
            revision = reply.revision;
            let delivered = self.deliver_events(&scope).await;
            if let Err(error) = delivered {
                talos_logging::report_error(&error);
                self.retry_execution_delivery(id, true).await;
                return Ok(());
            }
            self.settle_pending_if_idle(id).await?;
            if !reply.active && !reply.queue.messages.is_empty() && !idle_with_pending {
                idle_with_pending = true;
                continue;
            }
            if reply.waiting_for_input {
                return Ok(());
            }
            if !reply.active {
                if !self
                    .delivery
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
