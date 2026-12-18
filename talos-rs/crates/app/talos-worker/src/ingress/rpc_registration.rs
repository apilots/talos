//! Registration deletion reuses the Worker's original global admission gate.
use super::*;

impl AgentHarnessRpcAdapter {
    /// Renew the same lease in place, or replace a registration and cancel its
    /// old streams. Renewal must not change the execution's lease identity.
    pub fn install_registration(
        &self,
        registration: Registration,
        deadline: Instant,
    ) -> TalosResult<()> {
        self.install_node_registration(&self.execution.node_id, registration, deadline)
    }

    /// Attach the control plane's verified UUID to this same execution runtime.
    /// The host alias and its private credential retain their independent lifetime.
    pub fn install_node_registration(
        &self,
        node_id: &str,
        registration: Registration,
        deadline: Instant,
    ) -> TalosResult<()> {
        if deadline <= Instant::now()
            || node_id.trim().is_empty()
            || registration.lease_token.is_empty()
            || registration.owner_user_id.is_empty()
        {
            return Err(invalid_request());
        }
        let lease = Lease {
            node_id: node_id.into(),
            token_hash: Sha256::digest(registration.lease_token.as_bytes()).into(),
            owner: AuthorizationOwner::User(registration.owner_user_id),
            deadline: watch::channel(deadline).0,
            revoked: CancellationToken::new(),
        };
        let mut current = self
            .execution
            .lease
            .lock()
            .expect("Agent lease lock poisoned");
        if let Some(previous) = current.as_ref() {
            if previous.node_id == lease.node_id
                && previous.token_hash == lease.token_hash
                && previous.owner == lease.owner
            {
                previous.deadline.send_replace(deadline);
                return Ok(());
            }
        }
        if let Some(previous) = current.replace(lease) {
            previous.revoked.cancel();
            if let Some(revoked) = &self.execution.registration_revoked {
                revoked();
            }
        }
        Ok(())
    }

    pub(super) async fn registration_admission(
        &self,
        request: pb::SetRegistrationAdmissionRequest,
    ) -> TalosResult<()> {
        // Carrier authorization remains valid for acknowledgements and rollback,
        // while normal remote product calls use authorize_admission as well.
        let lease = self
            .execution
            .authorize_transport(&node_pb::decode_auth(request.auth)?)?;
        if lease.owner == AuthorizationOwner::Host {
            return Err(invalid_request());
        }
        let _reservation = if request.blocked {
            Some(
                self.execution
                    .session_gate
                    .reserve_exclusive(false)
                    .map_err(|error| {
                        if error.is_code(ErrorCode::ActiveTurnRunning) {
                            TalosError::localized(
                                talos_error::ErrorLocalization::ComputerDeletionActive,
                            )
                            .with_source(error)
                        } else {
                            error
                        }
                    })?,
            )
        } else {
            None
        };
        use agent_protocol::RegistrationAdmission;
        use pb::set_registration_admission_request::ManagedDesktop;
        let desktop = match (request.blocked, request.managed_desktop) {
            (true, Some(ManagedDesktop::RejectController(true))) => {
                Some(RegistrationAdmission::StopManaged)
            }
            (true, Some(ManagedDesktop::IdleBeforeUnixSeconds(idle_before))) => {
                // The registration fence holds admission while the Worker checks
                // its own queues. Explicit stops keep their normal precedence.
                if self.execution.has_queued_messages() {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Talo has queued messages.",
                    ));
                }
                Some(RegistrationAdmission::SleepManaged { idle_before })
            }
            (false, None) => Some(RegistrationAdmission::Unblock),
            (true, None) => None,
            _ => return Err(invalid_request()),
        };
        match (desktop, &self.execution.managed_desktop_admission) {
            (Some(admission), Some(probe)) => probe(admission, lease.revoked.clone()).await?,
            (
                Some(
                    RegistrationAdmission::StopManaged | RegistrationAdmission::SleepManaged { .. },
                ),
                None,
            ) => {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Talo desktop admission is unavailable.",
                ));
            }
            _ => {}
        }
        *self
            .execution
            .blocked_registration
            .lock()
            .expect("Registration admission lock") = request.blocked.then_some(lease.token_hash);
        Ok(())
    }
}

#[cfg(test)]
#[path = "rpc_registration_tests.rs"]
mod tests;
