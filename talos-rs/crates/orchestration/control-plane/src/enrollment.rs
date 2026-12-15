//! Short-lived, owner-bound installation codes. A restart invalidates unclaimed codes.
use super::*;
use talos_types::WorkerEnrollmentResponse;

const CODE_TTL: i64 = 600;
const CREDENTIAL_TTL: i64 = 365 * 24 * 60 * 60;
const MAX_PENDING: usize = 10_000;

#[derive(Default)]
pub(super) struct PendingEnrollments {
    // Only a digest and the owner's ID are retained, never a session or access token.
    codes: HashMap<[u8; 32], (String, i64)>,
}

impl AgentNodeService {
    pub async fn issue_worker_enrollment(
        &self,
        actor: &Actor,
    ) -> TalosResult<WorkerEnrollmentResponse> {
        ensure_management_actor(actor)?;
        let code = new_token()?;
        let mut pending = self.enrollments.lock().await;
        let issued_at = now();
        pending
            .codes
            .retain(|_, (owner, expiry)| *expiry > issued_at && owner != &actor.user_id);
        if pending.codes.len() >= MAX_PENDING {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Too many pending Worker enrollments",
            ));
        }
        let expires_at = issued_at + CODE_TTL;
        pending
            .codes
            .insert(hash_token(&code), (actor.user_id.clone(), expires_at));
        Ok(WorkerEnrollmentResponse { code, expires_at })
    }

    pub async fn redeem_worker_enrollment(
        &self,
        code: &str,
        display_name: String,
    ) -> TalosResult<CreatedNode> {
        if code.len() != 43 {
            return Err(unauthenticated());
        }
        validate_display_name(&display_name)?;
        // Consume before the first storage await. Concurrent redemptions cannot both create nodes.
        let (owner, expires_at) = self
            .enrollments
            .lock()
            .await
            .codes
            .remove(&hash_token(code))
            .ok_or_else(unauthenticated)?;
        let timestamp = now();
        if expires_at <= timestamp {
            return Err(unauthenticated());
        }
        self.create_node(
            &Actor::regular(owner),
            CreateNodeRequest {
                display_name,
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: timestamp + CREDENTIAL_TTL,
            },
        )
        .await
    }
}

#[cfg(test)]
#[path = "enrollment_tests.rs"]
mod tests;
