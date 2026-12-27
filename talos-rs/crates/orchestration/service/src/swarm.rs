//! Swarm operations for the trusted host. Role callers receive only board access.
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::SqliteExecutionStore;
use talos_swarm::TurnGrant;
pub use talos_swarm::{Role, RoleScope};
use talos_types::swarm::{BoardReply, BoardRequest, Revision};
use talos_types::AgentProviderKind;

#[derive(Clone)]
pub struct SwarmService {
    store: Arc<SqliteExecutionStore>,
}

impl crate::TalosService {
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

    /// The host supplies an independently admitted private member execution.
    pub async fn bind(&self, coordinator: &RoleScope, member: &RoleScope) -> TalosResult<()> {
        self.store.bind_swarm_member(coordinator, member).await
    }

    pub async fn revoke_member(
        &self,
        coordinator: &RoleScope,
        member: &RoleScope,
    ) -> TalosResult<()> {
        self.store.revoke_swarm_member(coordinator, member).await
    }

    pub async fn advance_plan(&self, coordinator: &RoleScope) -> TalosResult<Revision> {
        self.store.advance_swarm_plan(coordinator).await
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
