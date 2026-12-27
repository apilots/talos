//! Owner operations on the selected Computer.
mod dispatch;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{SqliteExecutionStore, SwarmDispatch};
use talos_types::swarm::{
    BoardPage, BoardPageRequest, OwnerAction, PlanDecision, SwarmOwner, TaskSnapshot,
};

impl crate::TalosService {
    async fn swarm_owner(&self, actor: &crate::Actor, session_id: &str) -> TalosResult<SwarmOwner> {
        let source = self.access.load_session_binding(actor, session_id).await?;
        if actor.auth_disabled || source.user_id != actor.user_id || source.bound_agent_id.is_some()
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(SwarmOwner {
            account_id: actor.user_id.clone(),
            computer_id: actor
                .selected_computer
                .clone()
                .unwrap_or_else(|| talos_types::LOCAL_COMPUTER_ID.into()),
            session_id: source.id,
        })
    }

    pub async fn swarm_task(
        &self,
        actor: &crate::Actor,
        session_id: &str,
        task_id: &str,
    ) -> TalosResult<TaskSnapshot> {
        let owner = self.swarm_owner(actor, session_id).await?;
        self.swarm_store()?.swarm_snapshot(&owner, task_id).await
    }

    pub async fn swarm_board_page(
        &self,
        actor: &crate::Actor,
        session_id: &str,
        task_id: &str,
        page: BoardPageRequest,
    ) -> TalosResult<BoardPage> {
        let owner = self.swarm_owner(actor, session_id).await?;
        self.swarm_store()?
            .swarm_owner_board(&owner, task_id, page)
            .await
    }

    pub async fn decide_swarm_plan(
        &self,
        actor: &crate::Actor,
        session_id: &str,
        decision: &PlanDecision,
    ) -> TalosResult<TaskSnapshot> {
        let owner = self.swarm_owner(actor, session_id).await?;
        if let OwnerAction::Edit(plan) = &decision.action {
            talos_swarm::validate_plan(plan)?;
        }
        let store = self.swarm_store()?;
        let receipt = store.decide_swarm_plan(&owner, decision).await?;
        if receipt.status == talos_types::swarm::TaskStatus::Cancelling {
            // Revoke in SQLite before contacting the Harness. Replaying the same
            // request rechecks live targets and retries incomplete cleanup.
            let targets = store
                .swarm_pending_interrupts(&owner, &receipt.task_id, &receipt.revision)
                .await?;
            let mut pending = false;
            for target in targets {
                let Ok(_lease) = self.turns.pin_session(&target.identity.session_id) else {
                    pending = true;
                    continue;
                };
                let result = self.turns.interrupt(target).await;
                if matches!(
                    result,
                    Err(_) | Ok(talos_agent_api::AgentInterruptOutcome::CleanupUnconfirmed { .. })
                ) {
                    pending = true;
                }
            }
            if pending
                && !store
                    .swarm_pending_interrupts(&owner, &receipt.task_id, &receipt.revision)
                    .await?
                    .is_empty()
            {
                return Err(TalosError::new(
                    ErrorCode::RunCleanupUnconfirmed,
                    "Swarm cancellation is pending. Retry this request.",
                ));
            }
        }
        if matches!(decision.action, OwnerAction::Confirm)
            && receipt.status == talos_types::swarm::TaskStatus::Active
        {
            self.wake_swarm(owner, receipt.task_id.clone());
        }
        Ok(receipt)
    }

    fn swarm_store(&self) -> TalosResult<&SqliteExecutionStore> {
        self.sessions.execution_store.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "This host has no execution store.",
            )
        })
    }
}

#[cfg(test)]
#[path = "swarm_tests.rs"]
mod tests;

#[cfg(test)]
mod dispatch_tests;
