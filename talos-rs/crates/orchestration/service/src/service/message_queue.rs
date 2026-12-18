use super::*;
use agent_protocol::{QueueCommand, QueueReply};

impl TalosService {
    async fn queue_operation(
        &self,
        actor: &Actor,
        id: &str,
        mut command: QueueCommand,
    ) -> ServiceResult<QueueReply> {
        let session = self.access.load_session(actor, id).await?;
        if !matches!(command, QueueCommand::List) {
            self.sessions.ensure_execution_supported(id).await?;
        }
        let _admission = self
            .nodes
            .acquire_managed_worker(actor, &session.execution_node_id)
            .await?;
        let automation = self.turns.installed_automation();
        let activation = match &mut command {
            QueueCommand::Add(input) => Some((input, None)),
            QueueCommand::Update { input, message_id } => Some((input, Some(message_id.as_str()))),
            _ => None,
        };
        let mut _guard = None;
        if let (Some(automation), Some((input, own))) = (automation.as_ref(), activation) {
            if talos_types::explicit_automation_mode(input)?.is_some() {
                _guard = Some(automation.lock(id).await);
                automation.validate_user_input(id, input, own).await?;
                *input = automation
                    .normalize_activation(&session, input.clone())
                    .await?;
            }
        }
        self.turns.queue_command(&session, command).await
    }
    pub async fn add_queued_message(
        &self,
        actor: &Actor,
        request: MessageQueueAddRequest,
    ) -> ServiceResult<MessageQueue> {
        Ok(self
            .queue_operation(actor, &request.session_id, QueueCommand::Add(request.input))
            .await?
            .queue)
    }
    pub async fn list_message_queue(
        &self,
        actor: &Actor,
        request: MessageQueueListRequest,
    ) -> ServiceResult<MessageQueue> {
        Ok(self
            .queue_operation(actor, &request.session_id, QueueCommand::List)
            .await?
            .queue)
    }
    pub async fn update_queued_message(
        &self,
        actor: &Actor,
        request: MessageQueueUpdateRequest,
    ) -> ServiceResult<MessageQueue> {
        Ok(self
            .queue_operation(
                actor,
                &request.session_id,
                QueueCommand::Update {
                    message_id: request.message_id,
                    input: request.input,
                },
            )
            .await?
            .queue)
    }
    pub async fn delete_queued_message(
        &self,
        actor: &Actor,
        request: MessageQueueDeleteRequest,
    ) -> ServiceResult<MessageQueue> {
        Ok(self
            .queue_operation(
                actor,
                &request.session_id,
                QueueCommand::Delete(request.message_id),
            )
            .await?
            .queue)
    }
    pub async fn reorder_message_queue(
        &self,
        actor: &Actor,
        request: MessageQueueReorderRequest,
    ) -> ServiceResult<MessageQueue> {
        Ok(self
            .queue_operation(
                actor,
                &request.session_id,
                QueueCommand::Reorder {
                    message_ids: request.message_ids,
                },
            )
            .await?
            .queue)
    }
    pub async fn start_queued_message(
        &self,
        actor: &Actor,
        request: MessageQueueStartRequest,
    ) -> ServiceResult<StartTurnResponse> {
        let session = self.access.load_session(actor, &request.session_id).await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let _admission = self
            .nodes
            .acquire_managed_worker(actor, &session.execution_node_id)
            .await?;
        self.turns
            .start_queued_message(session, request.message_id.as_deref())
            .await
    }
}
