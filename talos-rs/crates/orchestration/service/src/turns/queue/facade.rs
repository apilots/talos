use crate::{Actor, ServiceResult, TalosService};
use agent_protocol::{QueueCommand, QueueReply};
use talos_types::*;

impl TalosService {
    async fn queue_operation(
        &self,
        actor: &Actor,
        id: &str,
        command: QueueCommand,
    ) -> ServiceResult<QueueReply> {
        let session = self.load_input_session(actor, id).await?;
        if session.session_kind == SessionKind::Work
            || (session.session_kind == SessionKind::Primary
                && matches!(command, QueueCommand::Steer { .. }))
        {
            return Err(talos_error::TalosError::authorization_denied());
        }
        if !matches!(command, QueueCommand::List) {
            self.sessions.ensure_execution_supported(id).await?;
        }
        if session.tree_root_session_id.is_some() {
            if let QueueCommand::Add(input) | QueueCommand::Update { input, .. } = &command {
                crate::turns::side_chat::validate_side_input(input)?;
            }
        }
        let (command, before_commit) = match command {
            QueueCommand::Add(input) => {
                let (input, hook) = self.prepare_queue_automation(&session, input, None).await?;
                (QueueCommand::Add(input), hook)
            }
            QueueCommand::Update { message_id, input } => {
                let (input, hook) = self
                    .prepare_queue_automation(&session, input, Some(message_id.clone()))
                    .await?;
                (QueueCommand::Update { message_id, input }, hook)
            }
            other => (other, None),
        };
        self.turns
            .queue_command_with_hook(&session, command, before_commit)
            .await
    }

    async fn prepare_queue_automation(
        &self,
        session: &talos_store::session::SessionRecord,
        mut input: AgentUserInput,
        own_message: Option<String>,
    ) -> ServiceResult<(AgentUserInput, Option<crate::turns::TurnBeforeCommit>)> {
        if explicit_automation_mode(&input)?.is_none() {
            return Ok((input, None));
        }
        let automation = self.automation()?.clone();
        let context = self
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
            .await?;
        input = automation.normalize_activation(&context, input).await?;
        let session_id = session.id.clone();
        let normalized = input.clone();
        let hook: crate::turns::TurnBeforeCommit = Box::new(move |_, _| {
            Box::pin(async move {
                let guard = automation.lock(&session_id).await;
                automation
                    .validate_user_input(&session_id, &normalized, own_message.as_deref())
                    .await?;
                Ok(Box::new(guard) as Box<dyn Send>)
            })
        });
        Ok((input, Some(hook)))
    }
    pub async fn add_queued_message(
        &self,
        actor: &Actor,
        request: MessageQueueAddRequest,
    ) -> ServiceResult<MessageQueue> {
        self.add_queued_message_with_receipt(actor, request)
            .await
            .map(|(queue, _)| queue)
    }

    pub async fn add_queued_message_with_receipt(
        &self,
        actor: &Actor,
        request: MessageQueueAddRequest,
    ) -> ServiceResult<(MessageQueue, String)> {
        let reply = self
            .queue_operation(actor, &request.session_id, QueueCommand::Add(request.input))
            .await?;
        let id = reply
            .added_message_id
            .ok_or_else(|| talos_error::TalosError::internal("Missing queue admission receipt"))?;
        Ok((reply.queue, id))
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
        self.queue_operation(
            actor,
            &request.session_id,
            QueueCommand::Start {
                message_id: request.message_id,
            },
        )
        .await?
        .started
        .ok_or_else(|| TalosError::internal("Missing queue admission receipt"))
    }
}
