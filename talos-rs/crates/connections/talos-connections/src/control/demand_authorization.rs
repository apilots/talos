//! Short-lived Control authority for a reservation, never a product grant.
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::RouteOperation;
use tokio_util::sync::CancellationToken;

use crate::control::{CurrentProofRef, GrantAuthority};
use crate::provisioning::DemandRequest;

#[derive(Clone)]
pub(crate) struct DemandAuthorization {
    authority: GrantAuthority,
    proof: CurrentProofRef,
    generation: u64,
    deployment: u64,
    epoch: String,
    session: String,
    operations: Vec<RouteOperation>,
    lease_cancel: CancellationToken,
    deadline: i64,
}

impl DemandAuthorization {
    pub(crate) fn capture(
        authority: &GrantAuthority,
        req: &DemandRequest,
        proof: CurrentProofRef,
        session: String,
        mut operations: Vec<RouteOperation>,
        lease: (i64, CancellationToken),
    ) -> TalosResult<Self> {
        operations.sort_unstable();
        operations.dedup();
        let generation =
            authority.verify_device_approved(&req.issuer, &req.owner_user_id, &req.device_id)?;
        Ok(Self {
            authority: authority.clone(),
            proof,
            generation,
            deployment: authority.deployment_revision(),
            epoch: authority.authority_epoch(),
            session,
            operations,
            lease_cancel: lease.1,
            deadline: lease.0,
        })
    }

    pub(crate) fn valid(&self, issuer: &str, owner: &str, device: &str, now: i64) -> bool {
        self.deadline > now
            && !self.lease_cancel.is_cancelled()
            && self
                .proof
                .verify_current(now, owner)
                .is_ok_and(|expiry| expiry > now)
            && self.authority.demand_current(issuer, owner, device, self)
    }

    pub(crate) fn check(&self, req: &DemandRequest, now: i64) -> TalosResult<()> {
        if self.valid(&req.issuer, &req.owner_user_id, &req.device_id, now) {
            Ok(())
        } else {
            Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Activation authority expired or was revoked.",
            ))
        }
    }

    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.proof.fingerprint() == other.proof.fingerprint()
            && self.session == other.session
            && self.operations == other.operations
            && self.generation == other.generation
            && self.deployment == other.deployment
            && self.epoch == other.epoch
    }

    pub(crate) fn fingerprint(&self) -> &str {
        self.proof.fingerprint()
    }
    pub(crate) fn is_current(
        &self,
        generation: u64,
        deployment: u64,
        epoch: &str,
        revoked: bool,
    ) -> bool {
        !revoked
            && self.generation == generation
            && self.deployment == deployment
            && self.epoch == epoch
    }
}
