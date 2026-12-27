//! Swarm plan validation and board authority for a single, host-admitted execution.
mod plan;
mod workflow;
pub use workflow::{member_brief, preview};

pub use plan::validate_plan;
use talos_error::{TalosError, TalosResult};
use talos_types::AgentProviderKind;

pub use talos_types::swarm::{Role, RoleScope};

/// The host owns the only handle. A borrowed scope cannot outlive it or race
/// exclusive revocation. Store rechecks live authority in each transaction.
#[must_use]
pub struct TurnGrant {
    scope: Option<RoleScope>,
    provider: AgentProviderKind,
}

impl TurnGrant {
    pub fn issue(scope: RoleScope, provider: AgentProviderKind) -> TalosResult<Self> {
        scope.validate()?;
        Ok(Self {
            scope: Some(scope),
            provider,
        })
    }

    pub fn scope(&self) -> TalosResult<&RoleScope> {
        self.scope
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)
    }

    pub fn for_provider(&self, expected: &AgentProviderKind) -> TalosResult<&RoleScope> {
        if &self.provider != expected {
            return Err(TalosError::authorization_denied());
        }
        self.scope()
    }

    pub fn revoke(&mut self) {
        self.scope = None;
    }
}

#[cfg(test)]
#[path = "grant_tests.rs"]
mod tests;
