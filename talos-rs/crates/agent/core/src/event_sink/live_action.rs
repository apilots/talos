use super::*;

pub(super) type ActionReply = mpsc::Sender<talos_types::UserActionResponse>;

pub(super) struct LiveAction {
    pub(super) action: talos_types::PendingUserAction,
    // Dropping the sender hands this exact action to durable settlement.
    pub(super) reply: Option<ActionReply>,
}

impl AgentEventPipelineState {
    pub(super) fn validate_live_response(&self, message: &AgentMessage) -> AgentResult<()> {
        if let Some((id, response)) = message.user_action_response() {
            let live = self
                .live_action
                .as_ref()
                .filter(|live| live.action.action_id == id)
                .ok_or_else(|| TalosError::new(ErrorCode::Conflict, "No matching live action"))?;
            live.action.params.validate_response(response)?;
            if live.reply.is_none() {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "Action is settling",
                ));
            }
        }
        Ok(())
    }
}

impl AgentEventSink {
    /// Publish one typed tool interaction without settling the invocation.
    pub async fn request_action(
        &self,
        action: talos_types::PendingUserAction,
        reply: ActionReply,
    ) -> AgentResult<()> {
        self.record_progress(
            [AgentEventPayload::UserActionRequested(
                talos_agent_api::AgentPendingInput::UserAction {
                    action: action.clone(),
                },
            )],
            Some(LiveAction {
                action,
                reply: Some(reply),
            }),
        )
        .await
    }

    /// Serialize the last in-flight completion with response admission.
    pub async fn handoff_action(&self, id: &str) {
        let mut state = self.inner.unreserved().await;
        if let Some(live) = state
            .live_action
            .as_mut()
            .filter(|live| live.action.action_id == id)
        {
            live.reply.take();
        }
    }
}
