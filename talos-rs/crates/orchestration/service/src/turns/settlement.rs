use std::future::Future;
use std::sync::Arc;

use agent_protocol::{
    AgentAdmission, AgentAdmissionPermit, AgentHarness, AgentInputParams, AgentInterruptParams,
    AgentRunSettlement, AgentSessionContext,
};
use talos_agent::ProviderInstanceKey;
use talos_agent_api::{AgentInterruptOutcome, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::driver::{execution_unavailable, invalid_request, Preflight};
use super::session_gate::{self, IngressReservation};
use super::AgentExecutionDriver;

struct ActiveInterrupt {
    harness: Arc<dyn AgentHarness>,
    cleanup_confirmed: bool,
}

pub(super) type TurnCleanupState = std::sync::Arc<
    std::sync::Mutex<
        Option<(
            Option<(
                Option<talos_run_control::SessionLease>,
                Box<dyn Send>,
                session_gate::Reservation,
            )>,
            Option<IngressReservation>,
            ProviderInstanceKey,
            Arc<dyn AgentHarness>,
        )>,
    >,
>;

impl AgentExecutionDriver {
    pub(super) async fn release_cleanup_state(
        &self,
        cleanup_state: &TurnCleanupState,
        identity: &AgentTurnRef,
        settlement: &AgentRunSettlement,
    ) {
        let taken = cleanup_state.lock().expect("cleanup state lock").take();
        let Some((mut owned, ingress, key, harness)) = taken else {
            return;
        };
        if let Ok(binding) = self.session_gate.active_binding(&identity.session_id) {
            if let Err(error) = self
                .finish_settlement(
                    harness.as_ref(),
                    &binding.context.session,
                    identity,
                    settlement,
                )
                .await
            {
                talos_logging::report_error(&error);
            }
        } else if let Some(store) = &self.execution_store {
            if let Ok(Some(scope)) = store.session_scope(&identity.session_id).await {
                if let Err(error) = self
                    .finish_settlement(harness.as_ref(), &scope, identity, settlement)
                    .await
                {
                    talos_logging::report_error(&error);
                }
            }
        }
        if owned.is_some() {
            self.active
                .lock()
                .expect("Agent active lock poisoned")
                .remove(&(key, identity.session_id.clone(), identity.turn_id.clone()));
        }
        let completed_binding = owned
            .as_mut()
            .and_then(|(_, _, reservation)| reservation.execution.take());
        drop(owned);
        drop(ingress);
        if matches!(settlement, AgentRunSettlement::Finished { .. }) {
            self.advance_queue(identity.session_id.clone(), completed_binding);
        }
        self.notify_queue(&identity.session_id);
    }

    pub(crate) async fn admit_input(
        &self,
        params: AgentInputParams,
        peer: Option<&str>,
    ) -> Preflight<AgentAdmission> {
        self.ensure_active()?;
        if self.harnesses.is_none() || self.execution_store.is_none() {
            return Err(execution_unavailable());
        }
        if params
            .bound_agent_id
            .as_deref()
            .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(invalid_request());
        }
        let peer = peer.ok_or_else(invalid_request)?;
        Self::validate_coordinator_id(peer)?;
        self.session_gate.authorize_active(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
            &params.identity,
            peer,
        )?;
        let key = ProviderInstanceKey::for_session(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
        );
        if !self
            .active
            .lock()
            .expect("Agent active lock poisoned")
            .contains(&(
                key.clone(),
                params.identity.session_id.clone(),
                params.identity.turn_id.clone(),
            ))
        {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Agent Turn is not active on this node",
            ));
        }
        let stopped = self.stopped.clone();
        let admission = self.harness(&key)?.submit_input(params).await?;
        Ok(Ok(AgentAdmission {
            events: admission.events,
            permit: AgentAdmissionPermit::new(async move {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => Err(execution_unavailable()),
                    result = admission.permit.consume() => result,
                }
            }),
        }))
    }

    pub(crate) async fn interrupt_turn(
        &self,
        params: AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<AgentInterruptOutcome> {
        Self::validate_coordinator_id(peer)?;
        if params
            .bound_agent_id
            .as_deref()
            .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(invalid_request());
        }
        let prepared = self.prepare_interrupt(&params, peer)?;
        self.finish_interrupt(params, peer, prepared).await
    }

    fn prepare_interrupt(
        &self,
        params: &AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<Option<ActiveInterrupt>> {
        self.ensure_active()?;
        let key = ProviderInstanceKey::for_session(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
        );
        let local = self
            .active
            .lock()
            .expect("Agent active lock poisoned")
            .contains(&(
                key.clone(),
                params.identity.session_id.clone(),
                params.identity.turn_id.clone(),
            ));
        if local {
            let cleanup_confirmed = self.session_gate.authorize_active(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
                &params.identity,
                peer,
            )?;
            Ok(Some(ActiveInterrupt {
                harness: self.harness(&key)?,
                cleanup_confirmed,
            }))
        } else {
            Ok(None)
        }
    }

    async fn finish_interrupt(
        &self,
        params: AgentInterruptParams,
        peer: &str,
        prepared: Option<ActiveInterrupt>,
    ) -> TalosResult<AgentInterruptOutcome> {
        if let Some(prepared) = prepared {
            prepared.harness.interrupt(params).await.map_err(|error| {
                if !prepared.cleanup_confirmed && error.is_code(ErrorCode::ResourceNotFound) {
                    TalosError::from_source(
                        ErrorCode::RunCleanupUnconfirmed,
                        "Agent Turn cleanup is not confirmed by this node instance",
                        error,
                    )
                } else {
                    error
                }
            })
        } else {
            let _ownership = self
                .session_owner_opt()
                .map(|owner| owner.pin(&params.identity.session_id))
                .transpose()?;
            let _reservation = self.session_gate.reserve_cancel_waiting(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
                &params.identity,
                peer,
                || !self.holds_turn(&params.identity),
            )?;
            let key = ProviderInstanceKey::for_session(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
            );
            let identity = params.identity.clone();
            let outcome = self.harness(&key)?.interrupt(params).await;
            match &outcome {
                Ok(AgentInterruptOutcome::Cancelled) => {
                    self.release_turn(&identity);
                    if let Some(store) = &self.execution_store {
                        if let Ok(Some(scope)) = store.session_scope(&identity.session_id).await {
                            if let Ok(Some(state)) = store.execution_state(&scope).await {
                                if state.active_turn.is_none() {
                                    let _ = self.session_gate.settled(
                                        &scope,
                                        &identity,
                                        state.history_cursor,
                                    );
                                }
                            }
                        }
                    }
                }
                Ok(AgentInterruptOutcome::CleanupUnconfirmed { .. }) => {
                    let _ = self
                        .session_gate
                        .mark_maintenance_cleanup_unconfirmed(&identity.session_id);
                }
                Err(error) if error.is_code(ErrorCode::RunCleanupUnconfirmed) => {
                    let _ = self
                        .session_gate
                        .mark_maintenance_cleanup_unconfirmed(&identity.session_id);
                }
                _ => {}
            }
            outcome
        }
    }

    async fn finish_settlement(
        &self,
        harness: &dyn AgentHarness,
        session: &AgentSessionContext,
        identity: &AgentTurnRef,
        settlement: &AgentRunSettlement,
    ) -> TalosResult<()> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = self
            .test_faults
            .as_ref()
            .and_then(|faults| faults.before_gate_release.as_ref())
        {
            hook(identity).await;
        }
        self.session_gate.cleaned(identity)?;
        let finished = matches!(settlement, AgentRunSettlement::Finished { .. });
        if finished || !harness.capabilities().durable_continuation {
            match harness
                .read_session_execution_state(session.clone())
                .await?
            {
                Some(state) if state.active_turn.is_none() => {
                    self.session_gate
                        .settled(session, identity, state.history_cursor)?;
                }
                _ if !finished => return Ok(()),
                _ => {}
            }
        }
        self.release_turn(identity);
        Ok(())
    }

    pub(super) async fn finish_disconnected(
        &self,
        harness: &Arc<dyn AgentHarness>,
        session: &AgentSessionContext,
        identity: &AgentTurnRef,
        settlement: impl Future<Output = TalosResult<AgentRunSettlement>>,
    ) {
        let receipt = match interrupt_disconnected(
            harness,
            session.provider_kind,
            session.bound_agent_id.as_deref(),
            identity,
        )
        .await
        {
            Ok(()) => settlement.await,
            Err(error) if error.is_code(ErrorCode::ResourceNotFound) => {
                tokio::select! {
                    biased;
                    receipt = settlement => receipt,
                    () = std::future::ready(()) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        let cleanup = match receipt {
            Ok(receipt) if confirms_cleanup(&receipt) => {
                self.finish_settlement(harness.as_ref(), session, identity, &receipt)
                    .await
            }
            Ok(_) => Err(TalosError::new(
                ErrorCode::RunCleanupUnconfirmed,
                "Disconnected Agent Turn settlement could not confirm cleanup",
            )),
            Err(error) => Err(error),
        };
        if let Err(error) = cleanup {
            talos_logging::report_error(&error);
            self.cleanup_failure
                .lock()
                .expect("Agent cleanup lock poisoned")
                .get_or_insert(error);
        }
    }

    pub(super) async fn complete_settlement(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
    ) -> TalosResult<()> {
        let scope = self.timeline_scope(&cursor.session_id).await?;
        self.write_timeline(
            &scope,
            agent_protocol::SessionTimelineRequest {
                delivery: true,
                generation: cursor.generation,
                settled_offset: Some(cursor.offset),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    }

    /// Publish only the notice newly committed with this settlement receipt.
    pub(super) async fn complete_settlement_with_notice(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
        notice: talos_agent_api::TimelineSystemNotice,
    ) -> TalosResult<bool> {
        if notice.identity.session_id != cursor.session_id
            || self
                .event_service
                .history_generation(&cursor.session_id)
                .await?
                != Some(cursor.generation)
        {
            return Err(super::notice::expired_notice_error());
        }
        let (event, inserted) = self
            .persist_notice(notice, Some(format!("settled:{}", cursor.offset)), false)
            .await?;
        self.complete_settlement(cursor).await?;
        if inserted {
            self.event_service.broadcast_committed(event);
        }
        Ok(inserted)
    }
}

pub(super) fn confirms_cleanup(settlement: &AgentRunSettlement) -> bool {
    !matches!(
        settlement,
        AgentRunSettlement::Finished { result: Err(error), .. }
            if error.is_code(ErrorCode::RunCleanupUnconfirmed)
    )
}

async fn interrupt_disconnected(
    harness: &Arc<dyn AgentHarness>,
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
    identity: &AgentTurnRef,
) -> TalosResult<()> {
    match harness
        .interrupt(AgentInterruptParams {
            provider_kind,
            bound_agent_id: bound_agent_id.map(str::to_owned),
            identity: identity.clone(),
        })
        .await
    {
        Err(error) => Err(error),
        Ok(AgentInterruptOutcome::CleanupUnconfirmed { .. }) => Err(TalosError::new(
            ErrorCode::RunCleanupUnconfirmed,
            "Disconnected Agent Turn cleanup could not be confirmed",
        )),
        Ok(_) => Ok(()),
    }
}
