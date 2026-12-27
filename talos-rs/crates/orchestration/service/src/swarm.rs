//! Swarm operations for the trusted host. Role callers receive only board access.
mod dispatch;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::SqliteExecutionStore;
use talos_swarm::TurnGrant;
pub use talos_swarm::{Role, RoleScope};
use talos_types::swarm::{
    BoardPage, BoardPageRequest, BoardReply, BoardRequest, OwnerAction, PlanDecision, Reservation,
    Revision, SwarmOwner, SwarmPlan, TaskSnapshot,
};
use talos_types::AgentProviderKind;

#[derive(Clone)]
pub struct SwarmService {
    store: Arc<SqliteExecutionStore>,
}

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
        self.swarm()?.store.swarm_snapshot(&owner, task_id).await
    }

    pub async fn swarm_board_page(
        &self,
        actor: &crate::Actor,
        session_id: &str,
        task_id: &str,
        page: BoardPageRequest,
    ) -> TalosResult<BoardPage> {
        let owner = self.swarm_owner(actor, session_id).await?;
        self.swarm()?
            .store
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
        let host = self.swarm()?;
        let receipt = host.store.decide_swarm_plan(&owner, decision).await?;
        if receipt.status == talos_types::swarm::TaskStatus::Cancelling {
            // Revoke in SQLite before contacting the Harness. Replaying the same
            // request rechecks live targets and retries incomplete cleanup.
            let targets = host
                .store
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
                && !host
                    .store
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

    pub fn swarm(&self) -> TalosResult<SwarmService> {
        self.sessions
            .execution_store
            .clone()
            .map(SwarmService::new)
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "This host has no execution store.",
                )
            })
    }
}

impl SwarmService {
    pub fn new(store: Arc<SqliteExecutionStore>) -> Self {
        Self { store }
    }

    pub async fn create(&self, coordinator: &RoleScope, objective: &str) -> TalosResult<()> {
        self.store.create_swarm_task(coordinator, objective).await
    }

    /// Allocate a fresh root for a confirmed reservation. Only the host selects its Provider.
    pub async fn provision(
        &self,
        owner: &SwarmOwner,
        task_id: &str,
        revision: &Revision,
        reservation: &Reservation,
        provider: AgentProviderKind,
    ) -> TalosResult<String> {
        self.store
            .provision_swarm_member(owner, task_id, revision, reservation, provider)
            .await
    }

    pub async fn revoke_member(
        &self,
        coordinator: &RoleScope,
        member: &RoleScope,
    ) -> TalosResult<()> {
        self.store.revoke_swarm_member(coordinator, member).await
    }

    /// Only an authenticated host can supply a scope. Recheck its live binding before launch.
    pub async fn admit(&self, scope: RoleScope) -> TalosResult<SwarmTurn> {
        let provider = self.store.verify_swarm_turn(&scope).await?;
        Ok(SwarmTurn {
            grant: TurnGrant::issue(scope, provider)?,
            store: self.store.clone(),
        })
    }
}

/// Owned by one admitted Turn. The host drops this handle before releasing the execution.
pub struct SwarmTurn {
    grant: TurnGrant,
    store: Arc<SqliteExecutionStore>,
}

impl SwarmTurn {
    /// Only a coordinator can propose. Confirmation always requires an authenticated user.
    pub async fn propose(&self, request_id: &str, plan: SwarmPlan) -> TalosResult<TaskSnapshot> {
        let scope = self.grant.scope()?;
        if scope.role != Role::Coordinator {
            return Err(TalosError::authorization_denied());
        }
        talos_swarm::validate_plan(&plan)?;
        self.store.propose_swarm_plan(scope, request_id, plan).await
    }

    /// Verify again at process launch, prompt submission and result acceptance.
    pub async fn verify_provider(&self, expected: AgentProviderKind) -> TalosResult<()> {
        let scope = self.grant.for_provider(&expected)?;
        if self.store.verify_swarm_turn(scope).await? != expected {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub fn revoke(&mut self) {
        self.grant.revoke();
    }

    pub async fn handle(&self, request: BoardRequest) -> BoardReply {
        // No transient grant escapes. The exclusive revoke requires this borrow to end.
        // The Store rechecks execution and membership in the same transaction as the effect.
        let result = match self.grant.scope() {
            Ok(scope) => self.store.swarm_board(scope, request).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(page) => BoardReply::Success(page),
            Err(error) => BoardReply::Error(error.to_api_error()),
        }
    }
}

#[cfg(test)]
#[path = "swarm_tests.rs"]
mod tests;

#[cfg(test)]
mod dispatch_tests;
