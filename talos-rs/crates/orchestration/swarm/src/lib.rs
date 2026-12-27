//! Swarm board authority for a single, host-admitted execution.

use std::sync::{Arc, Mutex};

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::swarm::{BoardRequest, Revision, MAX_BODY_BYTES, MAX_PAGE_SIZE};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Role {
    Coordinator,
    Member {
        member_id: String,
        assignment_id: String,
    },
}

/// Trusted execution state supplied by Service. Never deserialize it from a role request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoleScope {
    pub account_id: String,
    pub computer_id: String,
    pub session_id: String,
    pub generation: u64,
    pub turn_id: String,
    pub task_id: String,
    pub revision: Revision,
    pub role: Role,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.trim() == id && !id.contains(char::is_control)
}

/// Owned exclusively by the Turn lifecycle. Dropping it revokes every outstanding handle.
#[must_use]
pub struct TurnGrant(RoleGrant);

/// In-process capability for board reads and informational posts only.
#[derive(Clone)]
pub struct RoleGrant {
    binding: Arc<Mutex<Option<RoleScope>>>,
}

impl TurnGrant {
    /// Issue only after the host verifies isolation and admits the execution.
    pub fn issue(scope: RoleScope) -> TalosResult<Self> {
        let role_valid = match &scope.role {
            Role::Coordinator => true,
            Role::Member {
                member_id,
                assignment_id,
            } => valid_id(member_id) && valid_id(assignment_id),
        };
        if !role_valid
            || [
                &scope.account_id,
                &scope.computer_id,
                &scope.session_id,
                &scope.turn_id,
                &scope.task_id,
            ]
            .iter()
            .any(|id| !valid_id(id))
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(Self(RoleGrant {
            binding: Arc::new(Mutex::new(Some(scope))),
        }))
    }

    pub fn grant(&self) -> RoleGrant {
        self.0.clone()
    }

    pub fn revoke(&self) {
        if let Ok(mut binding) = self.0.binding.lock() {
            *binding = None;
        }
    }
}

impl Drop for TurnGrant {
    fn drop(&mut self) {
        self.revoke();
    }
}

impl RoleGrant {
    /// Service must hold the live execution and board state stable through this call.
    /// The grant lock serializes revocation with the synchronous effect or receipt lookup.
    /// Do not re-enter this grant or end the Turn from inside `apply`.
    pub fn commit<T>(
        &self,
        live: Option<&RoleScope>,
        request: BoardRequest,
        apply: impl FnOnce(&RoleScope, BoardRequest) -> TalosResult<T>,
    ) -> TalosResult<T> {
        let mut binding = self
            .binding
            .lock()
            .map_err(|_| TalosError::authorization_denied())?;
        let Some(scope) = binding.as_ref() else {
            return Err(TalosError::authorization_denied());
        };
        if live != Some(scope) {
            *binding = None;
            return Err(TalosError::authorization_denied());
        }
        validate(&request, &scope.revision)?;
        apply(scope, request)
    }
}

fn validate(request: &BoardRequest, current: &Revision) -> TalosResult<()> {
    match request {
        BoardRequest::Read(page) => {
            if (page.after_seq.is_some() && page.before_seq.is_some())
                || page
                    .limit
                    .is_some_and(|limit| !(1..=MAX_PAGE_SIZE).contains(&limit))
            {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Invalid Swarm board page.",
                ));
            }
        }
        BoardRequest::Post(post) => {
            if post.client_request_id.len() > 128
                || !valid_id(&post.client_request_id)
                || post.body.len() > MAX_BODY_BYTES
                || post.body.trim().is_empty()
                || post.body.contains('\0')
            {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Invalid Swarm board post.",
                ));
            }
            if &post.expected_revision != current {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Stale Swarm revision.",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "grant_tests.rs"]
mod tests;
