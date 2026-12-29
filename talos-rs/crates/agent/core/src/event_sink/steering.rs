use super::*;
use talos_run_control::InputBoundary;

impl AgentEventPipelineState {
    async fn pending(&self) -> AgentResult<Vec<AgentMessage>> {
        if !self.may_have_steering {
            return Ok(Vec::new());
        }
        let Some(journal) = &self.journal else {
            return Ok(Vec::new());
        };
        journal
            .store
            .pending_steering(&journal.session, &self.reducer.identity().turn_id)
            .await
    }
}

impl AgentEventSink {
    pub async fn set_compacting(&self, active: bool) {
        self.inner.unreserved().await.compacting = active;
    }

    pub async fn pending_steering(&self) -> AgentResult<Vec<AgentMessage>> {
        self.inner.unreserved().await.pending().await
    }

    pub(crate) async fn with_admission_barrier<T>(
        &self,
        boundary: InputBoundary,
        take: impl FnOnce(bool) -> T,
    ) -> AgentResult<T> {
        let state = self.inner.unreserved().await;
        let pending = boundary == InputBoundary::FinalAnswer && !state.pending().await?.is_empty();
        Ok(take(pending))
    }

    /// Validate the prepared prefix under the admission barrier, then compare
    /// again under the journal writer lock shared with withdrawal.
    pub async fn dispatch_steering(&self, ids: &[String]) -> AgentResult<bool> {
        let mut state = self.inner.unreserved().await;
        let pending = state.pending().await?;
        if pending.iter().map(|m| &m.message_id).ne(ids) {
            return Ok(false);
        }
        if pending.is_empty() {
            state.may_have_steering = false;
            return Ok(true);
        }
        let journal = state
            .journal
            .as_ref()
            .ok_or_else(|| TalosError::internal("Missing steering journal."))?;
        let mut reducer = state.reducer.clone();
        let mut events = Vec::new();
        for message in pending {
            events.extend(crate::event_admission::apply_user_message(
                &mut reducer,
                message,
            )?);
        }
        if !journal
            .store
            .dispatch_steering(&journal.session, events.clone(), &reducer.checkpoint())
            .await?
        {
            return Ok(false);
        }
        state.reducer = reducer;
        state.may_have_steering = false;
        // The durable progress reader catches up from the journal on a full channel.
        for event in events {
            let _ = state.event_tx.try_send(event);
        }
        Ok(true)
    }
}
