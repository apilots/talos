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
    ) -> TalosResult<Option<pb::ManagedWakeHint>> {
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
        let mut hint = None;
        let _automation_fence;
        let desktop = match (request.blocked, request.managed_desktop) {
            (true, Some(ManagedDesktop::RejectController(true))) => {
                Some(RegistrationAdmission::StopManaged)
            }
            (true, Some(ManagedDesktop::IdleBeforeUnixSeconds(idle_before))) => {
                // The registration fence holds admission while the Worker checks
                // its own queues. Explicit stops keep their normal precedence.
                _automation_fence =
                    self.execution
                        .automation_mutations
                        .try_write()
                        .map_err(|_| {
                            TalosError::new(ErrorCode::Conflict, "Worker automation is busy.")
                        })?;
                if self.execution.has_queued_messages() {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Talo has queued messages.",
                    ));
                }
                let AuthorizationOwner::User(owner) = &lease.owner else {
                    return Err(invalid_request());
                };
                hint = self.sleep_wake_hint(owner).await?;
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
        Ok(hint)
    }

    async fn sleep_wake_hint(&self, owner: &str) -> TalosResult<Option<pb::ManagedWakeHint>> {
        let automation = self.execution.automation_service()?;
        for event in automation.store.pending_settlements(None).await? {
            if matches!(automation.store.binding(&event.identity.session_id).await?,
                Some((user, _, true, _)) if user == owner)
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Talo automation settlement is pending.",
                ));
            }
        }
        let mut earliest: Option<pb::ManagedWakeHint> = None;
        for session_id in automation.store.active_sessions().await? {
            let Some((user, _, true, _)) = automation.store.binding(&session_id).await? else {
                continue;
            };
            if user != owner {
                continue;
            }
            let mut snapshot = automation.snapshot(&session_id).await?;
            if let Some(goal) = &snapshot.goal {
                if !automation
                    .can_dispatch_automation(
                        &session_id,
                        &talos_types::AutomationObjectRef::Goal {
                            goal_id: goal.id.clone(),
                        },
                    )
                    .await?
                {
                    snapshot.goal = None;
                }
            }
            if let Some(due_at) = crate::agent::automation::next_due_at(&snapshot) {
                if due_at <= chrono::Utc::now().timestamp() {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Talo automation is due.",
                    ));
                }
                if earliest
                    .as_ref()
                    .is_none_or(|previous| due_at < previous.due_at)
                {
                    earliest = Some(pb::ManagedWakeHint { session_id, due_at });
                }
            }
        }
        if let Some(store) = &self.execution.execution_store {
            if let Some(session_id) = store.pending_dream_root(owner).await? {
                let config = self
                    .execution
                    .config
                    .read()
                    .expect("Worker config lock")
                    .clone();
                let timezone = talos_config::parse_timezone(&config.timezone)?;
                let mut cron = croner::Cron::new(&config.automation.dream_memory_maintenance.cron);
                cron.with_seconds_required().with_dom_and_dow();
                let schedule = cron.parse().map_err(|error| {
                    TalosError::internal_with_source("Parse Dream maintenance schedule.", error)
                })?;
                let now = chrono::Utc::now();
                let next = schedule
                    .find_next_occurrence(&now.with_timezone(&timezone), false)
                    .map_err(|error| {
                        TalosError::internal_with_source("Find Dream maintenance schedule.", error)
                    })?;
                // Leave time for the managed Worker to register before the cron run.
                let due_at = (next.timestamp() - 30).max(now.timestamp() + 1);
                if earliest
                    .as_ref()
                    .is_none_or(|previous| due_at < previous.due_at)
                {
                    earliest = Some(pb::ManagedWakeHint { session_id, due_at });
                }
            }
        }
        Ok(earliest)
    }
}

#[cfg(test)]
#[path = "rpc_registration_tests.rs"]
mod tests;
